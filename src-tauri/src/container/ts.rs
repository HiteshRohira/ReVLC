//! Keyframes of MPEG transport streams (`.ts`, `.m2ts`, `.mts`: TV
//! recordings, camcorders, saved streams, Blu-rays). They have no index, so a
//! keyframe is found by its time: a search over the file by the timestamps in
//! it, then a short read forward.

use std::io::{Read, Seek, SeekFrom};

use super::source::Source;
use super::{ContainerKind, VideoCodec, VideoTrackIndex};

/// Read at a time while looking for a timestamp.
const PROBE: usize = 256 * 1024;
/// How much of either end is searched for the streams and the length.
const ENDS: u64 = 4 * 1024 * 1024;
/// The furthest back from a spot its keyframe is looked for, in ms.
const FURTHEST: i64 = 32_000;
/// The most read for one keyframe.
const MOST: u64 = 96 * 1024 * 1024;

/// One transport packet's use to us.
struct Packet<'a> {
    pid: u16,
    /// Whether a new PES packet or table starts here.
    starts: bool,
    /// The muxer marked it as a place to start decoding.
    random_access: bool,
    payload: &'a [u8],
}

fn packet(b: &[u8]) -> Option<Packet<'_>> {
    let b = b.get(..188)?;
    // Damaged, encrypted, or no payload.
    if b[0] != 0x47 || b[1] & 0x80 != 0 || b[3] & 0xC0 != 0 {
        return None;
    }
    let mut at = 4;
    let mut random_access = false;
    if b[3] & 0x20 != 0 {
        random_access = b[4] > 0 && b[5] & 0x40 != 0;
        at += 1 + b[4] as usize;
    }
    let payload = if b[3] & 0x10 != 0 { b.get(at..)? } else { &[] };
    Some(Packet { pid: u16::from_be_bytes([b[1] & 0x1F, b[2]]), starts: b[1] & 0x40 != 0, random_access, payload })
}

/// A video PES packet's timestamp (90 kHz) and where its data starts.
fn pes(b: &[u8]) -> Option<(u64, usize)> {
    if b.len() < 14 || b[..3] != [0, 0, 1] || b[7] & 0x80 == 0 {
        return None;
    }
    let t = |i: usize| b[i] as u64;
    let pts = (t(9) >> 1 & 7) << 30 | t(10) << 22 | (t(11) >> 1) << 15 | t(12) << 7 | t(13) >> 1;
    Some((pts, 9 + b[8] as usize))
}

/// The NAL units (or MPEG-2 sections) of `data`, without start codes.
fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let next = move |from: usize| data.get(from..).and_then(|d| d.windows(3).position(|w| w == [0, 0, 1])).map(|p| from + p);
    let mut at = next(0);
    std::iter::from_fn(move || {
        let start = at? + 3;
        at = next(start);
        let mut unit = &data[start..at.unwrap_or(data.len())];
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        Some(unit)
    })
}

/// Bits of a NAL unit, past its emulation prevention bytes.
struct Bits {
    data: Vec<u8>,
    at: usize,
}

impl Bits {
    fn new(unit: &[u8]) -> Self {
        let mut data = Vec::with_capacity(unit.len());
        for (i, &b) in unit.iter().enumerate() {
            if !(b == 3 && i >= 2 && unit[i - 2..i] == [0, 0]) {
                data.push(b);
            }
        }
        Self { data, at: 0 }
    }

    fn get(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | (self.data.get(self.at / 8)? >> (7 - self.at % 8) & 1) as u32;
            self.at += 1;
        }
        Some(v)
    }

    /// Exp-Golomb, unsigned; a signed one skips the same bits.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.get(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.get(zeros)?)
    }
}

/// From an H.264 SPS: the bits in a frame number (after two for the colour
/// plane, if any), when pictures can be single fields; `None` when they can't.
fn field_info(sps: &[u8]) -> Option<Option<(usize, usize)>> {
    let mut b = Bits::new(sps.get(..sps.len().min(512))?);
    b.get(8)?;
    let profile = b.get(8)?;
    b.get(16)?;
    b.ue()?;
    let mut planes = 0;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        let chroma = b.ue()?;
        if chroma == 3 {
            planes = b.get(1)? as usize * 2;
        }
        b.ue()?;
        b.ue()?;
        b.get(1)?;
        if b.get(1)? == 1 {
            for list in 0..if chroma == 3 { 12 } else { 8 } {
                if b.get(1)? == 1 {
                    let (mut last, mut next) = (8i64, 8i64);
                    for _ in 0..if list < 6 { 16 } else { 64 } {
                        if next != 0 {
                            let v = b.ue()? as i64;
                            next = (last + if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) } + 256) % 256;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    let frame_num = b.ue()? as usize + 4;
    match b.ue()? {
        0 => {
            b.ue()?;
        }
        1 => {
            b.get(1)?;
            b.ue()?;
            b.ue()?;
            for _ in 0..b.ue()?.min(255) {
                b.ue()?;
            }
        }
        _ => {}
    }
    b.ue()?;
    b.get(1)?;
    b.ue()?;
    b.ue()?;
    let frames_only = b.get(1)? == 1;
    Some((!frames_only).then_some((planes, frame_num)))
}

/// A keyframe's data, as it came.
pub struct Frame {
    pub ms: i64,
    /// Where it is in the file.
    pub at: u64,
    pub data: Vec<u8>,
}

pub struct TsReader {
    source: Source,
    /// 188 bytes a packet, or 192 with Blu-ray's and camcorders' time prefix.
    size: usize,
    pid: u16,
    codec: VideoCodec,
    /// The parameter sets the last keyframe came with, with start codes.
    params: Vec<u8>,
    /// See [`field_info`].
    fields: Option<(usize, usize)>,
    first: u64,
    pub duration_ms: i64,
}

impl TsReader {
    /// Opens the `track`th video stream of the first programme.
    pub fn open(mut source: Source, track: usize) -> Result<(Self, VideoTrackIndex), String> {
        let mut head = vec![0; 192 * 8];
        source.read_exact(&mut head).map_err(|e| e.to_string())?;
        let size = [188, 192].into_iter().find(|&s| (0..7).all(|i| head[i * s + (s - 188)] == 0x47)).ok_or("not a transport stream")?;
        let mut this = Self { source, size, pid: 0, codec: VideoCodec::Mpeg2, params: Vec::new(), fields: None, first: 0, duration_ms: 0 };

        let (mut map, mut video) = (None, None);
        this.walk(0, ENDS, |_, p| {
            if !p.starts || p.payload.is_empty() {
                return true;
            }
            let table = p.payload.get(1 + p.payload[0] as usize..).unwrap_or(&[]);
            if p.pid == 0 {
                map = map.or_else(|| programme_map(table));
            } else if Some(p.pid) == map {
                video = Some(video_stream(table, track));
            }
            video.is_none()
        })?;
        let (pid, codec) = video.flatten().ok_or("no video stream it can read")?;
        (this.pid, this.codec) = (pid, codec);

        this.first = this.time_after(0, ENDS)?.ok_or("no timestamps")?.0;
        let end = this.source.len();
        let mut last = None;
        let pid = this.pid;
        this.walk(end.saturating_sub(ENDS), ENDS, |_, p| {
            if p.pid == pid && p.starts {
                last = pes(p.payload).or(last);
            }
            true
        })?;
        this.duration_ms = this.ms(last.ok_or("no timestamps at the end")?.0);
        if this.duration_ms <= 0 {
            return Err("its timestamps start over".into());
        }

        let mut opening = None;
        this.scan(0, ENDS * 4, None, &mut |f| {
            opening = Some(f);
            false
        })?;
        let opening = opening.ok_or("no keyframe near the start")?;
        let format = this.format(&opening.data)?.ok_or("no decoder settings in the first keyframe")?;
        Ok((this, format))
    }

    /// What the decoder needs for this keyframe, if it's not as before: a
    /// recording can change format part-way (adverts, say).
    fn format(&mut self, data: &[u8]) -> Result<Option<VideoTrackIndex>, String> {
        let params = self.parameters(data);
        if params.is_empty() || params == self.params {
            return Ok(None);
        }
        if self.codec == VideoCodec::H264 {
            let sps = units(&params).find(|u| u[0] & 0x1F == 7).ok_or("no SPS")?;
            self.fields = field_info(sps).ok_or("unreadable SPS")?;
        }
        // H.264 and HEVC decoders read the size from the parameter sets.
        let (width, height) = match (&self.codec, params.get(4..7)) {
            (VideoCodec::Mpeg2, Some(b)) => ((b[0] as u32) << 4 | (b[1] as u32) >> 4, ((b[1] & 15) as u32) << 8 | b[2] as u32),
            (VideoCodec::Mpeg2, None) => return Err("no size".into()),
            _ => (0, 0),
        };
        let extradata = if self.codec == VideoCodec::Mpeg2 { Vec::new() } else { params.clone() };
        self.params = params;
        Ok(Some(VideoTrackIndex {
            index: 0,
            track_id: self.pid as u64,
            container: ContainerKind::Ts,
            codec: self.codec.clone(),
            width,
            height,
            rotation: 0,
            extradata,
            header_strip: Vec::new(),
            keyframes: Vec::new(),
            data_end_ms: None,
        }))
    }

    /// The last keyframe at or before `target` ms, and what the decoder needs
    /// for it if that's not as before.
    pub fn keyframe_before(&mut self, target: i64) -> Result<(Frame, Option<VideoTrackIndex>), String> {
        let target = target.clamp(0, self.duration_ms);
        let mut back = 1000;
        loop {
            let from = self.place_before(target - back)?;
            let mut found: Option<Frame> = None;
            let mut nearer = |f: Frame| {
                let past = f.ms > target;
                // At the very start, the first one there is.
                if !past || (found.is_none() && from == 0) {
                    found = Some(f);
                }
                !past
            };
            self.scan(from, MOST, Some(target), &mut nearer)?;
            if let Some(f) = found {
                if (f.ms - target).abs() > FURTHEST {
                    return Err("its timestamps jump".into());
                }
                let format = self.format(&f.data)?;
                return Ok((f, format));
            }
            if from == 0 || back >= FURTHEST {
                return Err("no keyframe there".into());
            }
            back *= 4;
        }
    }

    fn ms(&self, pts: u64) -> i64 {
        Self::ms_from(self.first, pts)
    }

    /// Calls `each` with the packets from `from` on, for `most` bytes, until
    /// it says to stop. Finds its place again after damage.
    fn walk(&mut self, from: u64, most: u64, mut each: impl FnMut(u64, Packet) -> bool) -> Result<(), String> {
        let lead = self.size - 188;
        let end = from.saturating_add(most).min(self.source.len());
        let mut at = from - from % self.size as u64;
        let mut buf = vec![0; PROBE / self.size * self.size];
        while at < end {
            self.source.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            let mut n = 0;
            while n < buf.len() {
                match self.source.read(&mut buf[n..]).map_err(|e| e.to_string())? {
                    0 => break,
                    more => n += more,
                }
            }
            let chunk = &buf[..n];
            let mut i = 0;
            while i + self.size <= n {
                if chunk[i + lead] != 0x47 {
                    let sync = |o: &usize| [0, 1, 2].iter().all(|k| chunk.get(o + lead + k * self.size).is_none_or(|&b| b == 0x47));
                    i = (i + 1..n).find(sync).unwrap_or(n);
                    continue;
                }
                if let Some(p) = packet(&chunk[i + lead..])
                    && !each(at + i as u64, p)
                {
                    return Ok(());
                }
                i += self.size;
            }
            if i == 0 {
                break;
            }
            at += i.min(n) as u64;
        }
        Ok(())
    }

    /// The first video timestamp from `from` on, and its place.
    fn time_after(&mut self, from: u64, most: u64) -> Result<Option<(u64, u64)>, String> {
        let (pid, mut found) = (self.pid, None);
        self.walk(from, most, |at, p| {
            if p.pid == pid && p.starts {
                found = pes(p.payload).map(|(pts, _)| (pts, at));
            }
            found.is_none()
        })?;
        Ok(found)
    }

    /// A place in the file at most a few seconds before `ms`.
    fn place_before(&mut self, ms: i64) -> Result<u64, String> {
        let (mut lo, mut hi) = ((0u64, 0i64), (self.source.len(), self.duration_ms + 1));
        for step in 0..40 {
            if ms - lo.1 <= 1000 || hi.0 - lo.0 <= 2 * PROBE as u64 {
                break;
            }
            // By the bitrate, aiming a little early; every third time, halfway.
            let part = if step % 3 == 2 { 0.5 } else { ((ms - 500 - lo.1) as f64 / (hi.1 - lo.1) as f64).clamp(0.01, 0.99) };
            let guess = lo.0 + ((hi.0 - lo.0) as f64 * part) as u64;
            match self.time_after(guess, (hi.0 - guess).min(ENDS * 4))? {
                Some((pts, _)) if self.ms(pts) <= ms => lo = (guess, self.ms(pts)),
                Some((pts, _)) => hi = (guess, self.ms(pts).min(hi.1)),
                None => hi.0 = guess,
            }
        }
        Ok(lo.0)
    }

    /// Calls `each` with the keyframes from `from` on, until it says to stop
    /// or the video is past `until` ms.
    fn scan(&mut self, from: u64, most: u64, until: Option<i64>, each: &mut dyn FnMut(Frame) -> bool) -> Result<(), String> {
        let (first, pid, codec, fields) = (self.first, self.pid, self.codec.clone(), self.fields);
        let clock = |pts| Self::ms_from(first, pts);
        let mut taking: Option<Frame> = None;
        let mut second_field = false;
        self.walk(from, most, |at, p| {
            if p.pid != pid {
                return true;
            }
            if p.starts {
                let here = pes(p.payload);
                if let Some(f) = &taking {
                    // Interlaced H.264 can have a picture's two fields apart.
                    if !second_field && fields.is_some_and(|info| single_field(&f.data, info)) {
                        second_field = true;
                        if let (Some(f), Some((_, start))) = (&mut taking, here) {
                            f.data.extend_from_slice(p.payload.get(start..).unwrap_or(&[]));
                            return true;
                        }
                    }
                    let f = taking.take().filter(|f| is_keyframe(&codec, &f.data));
                    if f.is_some_and(|f| !each(f)) {
                        return false;
                    }
                }
                second_field = false;
                let Some((pts, start)) = here else { return true };
                let ms = clock(pts);
                if until.is_some_and(|t| ms > t + 1000) {
                    return false;
                }
                let data = p.payload.get(start..).unwrap_or(&[]);
                if p.random_access || units(data).any(|u| starts_group(&codec, u)) {
                    taking = Some(Frame { ms, at, data: data.to_vec() });
                }
            } else if let Some(f) = &mut taking
                && f.data.len() < super::MAX_PACKET_BYTES
            {
                f.data.extend_from_slice(p.payload);
            }
            true
        })
    }

    /// How far `pts` is past `first`: 33 bits, which start over after a day.
    fn ms_from(first: u64, pts: u64) -> i64 {
        let ticks = pts.wrapping_sub(first) & ((1 << 33) - 1);
        (if ticks > 1 << 32 { ticks as i64 - (1 << 33) } else { ticks as i64 }) / 90
    }

    /// The parameter sets in a keyframe, with start codes.
    fn parameters(&self, data: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for u in units(data) {
            let ours = match (&self.codec, u) {
                (VideoCodec::H264, [b, ..]) => matches!(b & 0x1F, 7 | 8),
                (VideoCodec::Hevc, [b, ..]) => matches!(b >> 1 & 0x3F, 32..=34),
                (_, [b, ..]) => *b == 0xB3,
                _ => false,
            };
            // Some repeat them within one picture.
            if ours && !units(&out).any(|have| have == u) {
                // An MPEG-2 sequence header's size and rates, without its tables.
                let u = if self.codec == VideoCodec::Mpeg2 { &u[..u.len().min(7)] } else { u };
                out.extend_from_slice(&[0, 0, 1]);
                out.extend_from_slice(u);
            }
        }
        out
    }
}

/// Whether a NAL unit or section comes at the start of a group of pictures.
fn starts_group(codec: &VideoCodec, unit: &[u8]) -> bool {
    let Some(&b) = unit.first() else { return false };
    match codec {
        VideoCodec::H264 => matches!(b & 0x1F, 5 | 7),
        VideoCodec::Hevc => matches!(b >> 1 & 0x3F, 16..=21 | 32..=33),
        _ => b == 0xB3,
    }
}

/// Whether a picture decodes by itself.
fn is_keyframe(codec: &VideoCodec, data: &[u8]) -> bool {
    match codec {
        VideoCodec::H264 => units(data).find(|u| matches!(u.first().map(|b| b & 0x1F), Some(1 | 5))).is_some_and(|u| {
            let mut b = Bits::new(&u[1..u.len().min(16)]);
            u[0] & 0x1F == 5 || b.ue().and_then(|_| b.ue()).is_some_and(|kind| matches!(kind, 2 | 7))
        }),
        VideoCodec::Hevc => units(data).any(|u| matches!(u.first().map(|b| b >> 1 & 0x3F), Some(16..=21))),
        _ => units(data).any(|u| matches!(u, [0, _, b, ..] if b >> 3 & 7 == 1)),
    }
}

/// Whether an H.264 picture is one field of a frame.
fn single_field(data: &[u8], (planes, frame_num): (usize, usize)) -> bool {
    let Some(slice) = units(data).find(|u| matches!(u.first().map(|b| b & 0x1F), Some(1 | 5))) else { return false };
    let mut b = Bits::new(&slice[1..slice.len().min(24)]);
    let mut read = || {
        b.ue()?;
        b.ue()?;
        b.ue()?;
        b.get(planes + frame_num)?;
        b.get(1)
    };
    read() == Some(1)
}

/// The packet id of the first programme's map.
fn programme_map(table: &[u8]) -> Option<u16> {
    let end = 3 + (u16::from_be_bytes([table.get(1)? & 0x0F, *table.get(2)?]) as usize).checked_sub(4)?;
    let entries = table.get(8..end)?;
    entries.as_chunks::<4>().0.iter().find(|e| e[..2] != [0, 0]).map(|e| u16::from_be_bytes([e[2] & 0x1F, e[3]]))
}

/// The `track`th video stream in a programme map, if it's a kind we read.
fn video_stream(table: &[u8], track: usize) -> Option<(u16, VideoCodec)> {
    let end = 3 + (u16::from_be_bytes([table.get(1)? & 0x0F, *table.get(2)?]) as usize).checked_sub(4)?;
    let mut at = 12 + u16::from_be_bytes([table.get(10)? & 0x0F, *table.get(11)?]) as usize;
    let mut seen = 0;
    while at + 5 <= end.min(table.len()) {
        let e = &table[at..at + 5];
        let codec = match e[0] {
            0x01 | 0x10 | 0xD1 | 0xEA => Some(None),
            0x02 => Some(Some(VideoCodec::Mpeg2)),
            0x1B => Some(Some(VideoCodec::H264)),
            0x24 => Some(Some(VideoCodec::Hevc)),
            _ => None,
        };
        if let Some(codec) = codec {
            if seen == track {
                return codec.map(|c| (u16::from_be_bytes([e[1] & 0x1F, e[2]]), c));
            }
            seen += 1;
        }
        at += 5 + u16::from_be_bytes([e[3] & 0x0F, e[4]]) as usize;
    }
    None
}

#[cfg(test)]
mod tests {
    /// Engine-integration test, like `preview_it_…` in the parent module.
    #[test]
    #[ignore = "needs FFmpeg; run via engine-tests.yml or REVLC_TEST_FFMPEG=... cargo test -- --ignored preview_it"]
    fn preview_it_decodes_ts_and_mpeg2() {
        let ffmpeg = std::env::var_os("REVLC_TEST_FFMPEG").map(std::path::PathBuf::from).or_else(crate::keyframes::ffmpeg).expect("FFmpeg");
        let dir = std::env::temp_dir().join(format!("revlc-preview-ts-mpeg2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Six seconds of green, then six of blue.
        let source = ["-f", "lavfi", "-i", "color=c=green:s=640x360:d=6:r=25", "-f", "lavfi", "-i", "color=c=blue:s=640x360:d=6:r=25"];
        let join = ["-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0,format=yuv420p[v]", "-map", "[v]"];
        let kinds: &[(&str, &[&str])] = &[
            ("h264.ts", &["-c:v", "libx264", "-g", "20", "-bf", "2"]),
            ("open-gop.ts", &["-c:v", "libx264", "-g", "20", "-x264-params", "open-gop=1"]),
            ("h264.m2ts", &["-c:v", "libx264", "-g", "20", "-mpegts_m2ts_mode", "1"]),
            ("hevc.ts", &["-c:v", "libx265", "-g", "20", "-x265-params", "log-level=none"]),
            ("mpeg2.ts", &["-c:v", "mpeg2video", "-g", "12"]),
            ("mpeg2.mkv", &["-c:v", "mpeg2video", "-g", "12"]),
        ];
        for (name, encode) in kinds {
            let file = dir.join(name);
            let made = std::process::Command::new(&ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y"]).args(source).args(join).args(*encode).arg(&file).status();
            // An FFmpeg without that encoder can't make it.
            if !made.is_ok_and(|s| s.success()) {
                eprintln!("skipped {name}");
                continue;
            }
            let mut session = crate::preview::WarmSession::open(&file, 0).unwrap_or_else(|e| panic!("open {name}: {e}"));
            for (at, channel) in [(11_000, 2), (1_000, 1), (9_000, 2), (4_000, 1)] {
                let (pts, jpeg) = session.decode_nearest(at, 320).unwrap_or_else(|e| panic!("{name} at {at}: {e}"));
                assert!((pts - at).abs() <= 1_500, "{name}: {at} gave {pts}");
                let picture = image::load_from_memory(&jpeg).unwrap().to_rgb8();
                assert_eq!(picture.dimensions(), (320, 180), "{name}");
                let p = picture.get_pixel(160, 90);
                assert!(p[channel] > 100 && p[3 - channel] < 40, "{name} at {at}: {p:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
