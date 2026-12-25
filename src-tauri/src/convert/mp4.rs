//! Puts right what libVLC 3's MP4 muxer leaves out: it loses the keyframe
//! mark of the first H.264 picture an encoder makes (rewriting its start
//! codes copies it without its flags). Players that go by the file's list of
//! keyframes, libVLC too, then show nothing until the second one.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::Path;

/// The boxes on the way to a track's tables.
const PARENTS: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
/// The index of a day of video is far smaller.
const MOST: u64 = 512 << 20;

/// Marks the first picture of each H.264 track as the keyframe it is. The new
/// index goes at the end of the file and the old one becomes free space, so
/// nothing it points to moves.
pub fn mark_first_keyframe(path: &Path) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let end = file.metadata()?.len();
    let mut at = 0;
    while at < end {
        let (kind, size) = top_box(&mut file, at, end)?;
        if &kind == b"moov" {
            if size > MOST {
                return Err(broken());
            }
            let mut old = vec![0; size as usize];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut old)?;
            let new = marked(&old)?;
            if new == old {
                return Ok(());
            }
            file.seek(SeekFrom::End(0))?;
            if let Err(e) = file.write_all(&new).and_then(|()| file.flush()) {
                // As it was: that plays too, after a while.
                let _ = file.set_len(end);
                return Err(e);
            }
            file.seek(SeekFrom::Start(at + 4))?;
            return file.write_all(b"free");
        }
        at += size;
    }
    Err(broken())
}

fn broken() -> Error {
    Error::new(ErrorKind::InvalidData, "not an MP4 file as libVLC writes them")
}

/// The type and whole size of the file's box at `at`.
fn top_box(file: &mut File, at: u64, end: u64) -> Result<([u8; 4], u64)> {
    let mut head = [0; 16];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut head[..8])?;
    let (size, least) = match u32::from_be_bytes(head[..4].try_into().unwrap()) {
        // The real size follows, and is part of the header.
        1 => {
            file.read_exact(&mut head[8..])?;
            (u64::from_be_bytes(head[8..].try_into().unwrap()), 16)
        }
        n => (n.into(), 8),
    };
    if size < least || size > end - at {
        return Err(broken());
    }
    Ok((head[4..8].try_into().unwrap(), size))
}

/// The boxes in `data`, by type.
fn boxes(mut data: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    let mut found = Vec::new();
    while !data.is_empty() {
        let size = data.first_chunk().map_or(0, |n| u32::from_be_bytes(*n) as usize);
        if size < 8 || size > data.len() {
            return Err(broken());
        }
        found.push((&data[4..8], &data[..size]));
        data = &data[size..];
    }
    Ok(found)
}

fn make(kind: &[u8], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes(), kind, body].concat()
}

/// `data`, a run of boxes, with the mark added.
fn marked(data: &[u8]) -> Result<Vec<u8>> {
    let all = boxes(data)?;
    // The type of the track's first (and only) description, after the counts.
    let h264 = all.iter().any(|(kind, whole)| *kind == b"stsd" && whole.get(20..24).is_some_and(|codec| codec == b"avc1"));
    let mut out = Vec::with_capacity(data.len() + 4);
    for (kind, whole) in &all {
        let body = &whole[8..];
        if PARENTS.iter().any(|p| *kind == p.as_slice()) {
            out.extend(make(kind, &marked(body)?));
        } else if h264 && *kind == b"stss" {
            let count = body.get(4..8).map(|n| u32::from_be_bytes(n.try_into().unwrap())).ok_or_else(broken)?;
            let keyframes = &body[8..];
            if (keyframes.len() as u64) < u64::from(count) * 4 {
                return Err(broken());
            }
            if count > 0 && keyframes.starts_with(&[0, 0, 0, 1]) {
                out.extend_from_slice(whole);
                continue;
            }
            let count = count.checked_add(1).ok_or_else(broken)?;
            out.extend(make(kind, &[&body[..4], &count.to_be_bytes(), &[0, 0, 0, 1], keyframes].concat()));
        } else {
            out.extend_from_slice(whole);
        }
    }
    // Without a list every picture counts as a keyframe, which libVLC leaves
    // so when it knows of none.
    if h264 && !all.iter().any(|(kind, _)| *kind == b"stss") {
        out.extend(make(b"stss", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moov(codec: &[u8; 4], keyframes: Option<&[u32]>) -> Vec<u8> {
        let mut stbl = make(b"stsd", &[&[0; 12][..], codec, &[0; 8]].concat());
        if let Some(keys) = keyframes {
            let list: Vec<u8> = [0, keys.len() as u32].iter().chain(keys).flat_map(|n| n.to_be_bytes()).collect();
            stbl.extend(make(b"stss", &list));
        }
        [b"stbl", b"minf", b"mdia", b"trak", b"moov"].iter().fold(stbl, |inner, kind| make(*kind, &inner))
    }

    #[test]
    fn only_h264_tracks_get_the_mark_and_nothing_moves() {
        for (codec, before, after) in [
            (b"avc1", Some(&[251][..]), Some(&[1, 251][..])),
            (b"avc1", None, Some(&[1])),
            (b"avc1", Some(&[1, 251]), Some(&[1, 251])),
            (b"hvc1", Some(&[251]), Some(&[251])),
            (b"mp4a", None, None),
        ] {
            assert_eq!(marked(&moov(codec, before)).unwrap(), moov(codec, after), "{before:?}");
        }

        let path = std::env::temp_dir().join(format!("revlc-mp4-{}.mp4", std::process::id()));
        let media = make(b"mdat", b"pictures");
        std::fs::write(&path, [moov(b"avc1", Some(&[251])), media.clone()].concat()).unwrap();
        mark_first_keyframe(&path).unwrap();
        let mut old = moov(b"avc1", Some(&[251]));
        old[4..8].copy_from_slice(b"free");
        assert_eq!(std::fs::read(&path).unwrap(), [old, media, moov(b"avc1", Some(&[1, 251]))].concat());
        // Something else is left alone.
        let short = [&[0, 0, 0, 1][..], b"wide", &12u64.to_be_bytes()].concat();
        let mut long = moov(b"avc1", Some(&[251]));
        // More keyframes than it has.
        let count = long.len() - 5;
        long[count] = 9;
        for bad in [b"not one".to_vec(), short, long] {
            std::fs::write(&path, &bad).unwrap();
            assert!(mark_first_keyframe(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bad);
        }
        let _ = std::fs::remove_file(&path);
    }
}
