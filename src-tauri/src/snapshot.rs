//! Saving snapshots. libVLC takes about 0.35 s to write a 4K frame as PNG and
//! over a second for an 8K one, and the next snapshot can't be taken until
//! then. So it only hands over the frame, with no compression, and the
//! picture is made here, while the next frame can already be taken.

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};

use crate::{Session, folder_name, tiff_rgb};

/// Frames being saved at once. An uncompressed 8K one takes 100 MB, and a
/// held key asks for many.
const SAVING: usize = 3;

/// Held while libVLC takes one: what it's told about it belongs to the video
/// output, and each snapshot has to find its own file.
pub static TAKING: Mutex<()> = Mutex::new(());

/// Saves the frame on show in `dir`, and returns its file. `None` when
/// libVLC didn't hand it over.
pub fn save(core: &Session, dir: &Path, format: &str) -> Option<Result<PathBuf, String>> {
    static ROOM: (Mutex<usize>, Condvar) = (Mutex::new(SAVING), Condvar::new());
    struct Place;
    impl Drop for Place {
        fn drop(&mut self) {
            *ROOM.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            ROOM.1.notify_one();
        }
    }
    let mut room = ROOM.1.wait_while(ROOM.0.lock().unwrap_or_else(|e| e.into_inner()), |free| *free == 0).unwrap_or_else(|e| e.into_inner());
    *room -= 1;
    let _place = Place;
    drop(room);

    let (name, frame) = grab(core)?;
    let ext = match format {
        "png" | "tiff" => format,
        _ => "jpg",
    };
    let saved = encode(frame.width, frame.height, &frame.rgb, ext).and_then(|bytes| write_new(dir, &name, ext, &bytes));
    Some(saved.map_err(|_| format!("Couldn't save the snapshot in “{}”. Check that you can add files to that folder", folder_name(dir))))
}

struct Frame {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

/// The frame on show, and the name libVLC gives it.
fn grab(core: &Session) -> Option<(String, Frame)> {
    let _taking = TAKING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("revlc-snapshot-{}", uuid::Uuid::new_v4()));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(&dir).ok()?;
    core.engine.snapshot_raw(&dir);
    let file = std::fs::read_dir(&dir).ok().and_then(|mut d| d.next()?.ok()).map(|e| e.path());
    let taken = file.and_then(|f| Some((f.file_stem()?.to_str()?.to_string(), ppm(std::fs::read(&f).ok()?)?)));
    let _ = std::fs::remove_dir_all(&dir);
    taken
}

/// Reads a binary PPM with 8 bits per colour: "P6", the width, the height and
/// 255, each followed by one space or line end, then the pixels.
fn ppm(mut file: Vec<u8>) -> Option<Frame> {
    let mut at = 0;
    let mut word = || {
        let len = file[at..].iter().take(32).position(u8::is_ascii_whitespace)?;
        let word = str::from_utf8(&file[at..at + len]).ok()?;
        at += len + 1;
        Some(word)
    };
    let (kind, width, height, most) = (word()?, word()?.parse().ok()?, word()?.parse().ok()?, word()?);
    let whole = kind == "P6" && most == "255" && file.len() - at == width as usize * height as usize * 3;
    file.drain(..at);
    whole.then_some(Frame { width, height, rgb: file })
}

/// 8-bit RGB pixels as "png", "tiff" or "jpg".
pub fn encode(width: u32, height: u32, rgb: &[u8], ext: &str) -> io::Result<Vec<u8>> {
    match ext {
        "png" => {
            let mut bytes = Vec::new();
            // Loses nothing either way: only the file's size differs, and
            // this comes close to what libVLC makes, several times faster.
            PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::Adaptive)
                .write_image(rgb, width, height, ExtendedColorType::Rgb8)
                .map_err(io::Error::other)?;
            Ok(bytes)
        }
        "tiff" => Ok(tiff_rgb(width, height, rgb)),
        _ => {
            let mut bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut bytes, 92)
                .encode(rgb, width, height, ExtendedColorType::Rgb8)
                .map_err(io::Error::other)?;
            Ok(bytes)
        }
    }
}

/// Writes a new file in `dir`, named `name` if that's free. A picture that
/// can't be written whole is removed.
fn write_new(dir: &Path, name: &str, ext: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let lower = |n: &std::ffi::OsStr| n.to_string_lossy().to_lowercase();
    // Read at once: asking for each name takes long in a folder full of
    // numbered snapshots, above all on a network drive.
    let there: HashSet<String> = std::fs::read_dir(dir)?.flatten().map(|e| lower(&e.file_name())).collect();
    let taken = |n: &String| [ext, "png"].iter().any(|e| there.contains(&format!("{n}.{e}").to_lowercase()));
    for name in std::iter::once(name.to_string()).chain(next_names(name)).filter(|n| !taken(n)) {
        let out = dir.join(format!("{name}.{ext}"));
        let mut file = match std::fs::File::create_new(&out) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        return file.write_all(bytes).map(|()| out.clone()).inspect_err(|_| {
            let _ = std::fs::remove_file(&out);
        });
    }
    Err(io::Error::other("no free name"))
}

/// The names to try when `stem` is taken: sequential names go on counting,
/// others get a number.
pub fn next_names(stem: &str) -> impl Iterator<Item = String> + use<> {
    let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (base, first) = match stem.split_at(stem.len() - digits) {
        (base, num) if digits > 0 => (base.to_string(), num.parse::<u64>().unwrap_or(0) + 1),
        _ => (format!("{stem}-"), 1),
    };
    (first..).map(move |n| format!("{base}{n:0digits$}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_frame_is_read() {
        let frame = ppm(b"P6\n2 1\n255\n\n\x20cdef".to_vec()).unwrap();
        assert_eq!((frame.width, frame.height, &frame.rgb[..]), (2, 1, &b"\n cdef"[..]));
        for bad in [&b"P6\n2 1\n255\nabcde"[..], b"P5\n2 1\n255\nabcdef", b"P6\n2 1\n65535\nabcdefabcdef", b"P6\n2", b""] {
            assert!(ppm(bad.to_vec()).is_none());
        }
    }

    #[test]
    fn snapshots_never_replace_a_file() {
        let dir = std::env::temp_dir().join(format!("revlc-snapshot-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, ext: &str| write_new(&dir, name, ext, b"new").unwrap().file_name().unwrap().to_string_lossy().into_owned();
        std::fs::write(dir.join("Snap-00002.JPG"), b"old").unwrap();
        std::fs::write(dir.join("snap-00003.png"), b"old").unwrap();
        assert_eq!(save("snap-00001", "jpg"), "snap-00001.jpg");
        assert_eq!(save("snap-00001", "jpg"), "snap-00004.jpg");
        assert_eq!(save("snap-00002", "png"), "snap-00002.png");
        assert_eq!(save("film", "tiff"), "film.tiff");
        assert_eq!(save("film", "tiff"), "film-1.tiff");
        assert_eq!(std::fs::read(dir.join("Snap-00002.JPG")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
