//! AV1 keyframes on Macs without an AV1 decoder (everything before the M3):
//! VideoToolbox refuses them there, but macOS 13 and later decode AVIF
//! pictures in software, and an AVIF picture is an AV1 keyframe in a small
//! wrapper. So the keyframe gets that wrapper and ImageIO decodes it.

use std::ffi::c_void;
use std::ptr::null;

use super::macos::{CFDataCreate, CFDictionaryCreate, CFDictionaryRef, CFNumberCreate, CFStringRef, CFTypeRef, CfGuard, K_CF_NUMBER_SINT32_TYPE, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks};
use super::scale;

#[repr(C)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    fn CGImageSourceCreateWithData(data: CFTypeRef, options: CFDictionaryRef) -> CFTypeRef;
    fn CGImageSourceCreateThumbnailAtIndex(source: CFTypeRef, index: usize, options: CFDictionaryRef) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: CFStringRef;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> CFTypeRef;
    fn CGImageGetWidth(image: CFTypeRef) -> usize;
    fn CGImageGetHeight(image: CFTypeRef) -> usize;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CFTypeRef,
        bitmap_info: u32,
    ) -> CFTypeRef;
    fn CGContextDrawImage(context: CFTypeRef, rect: CGRect, image: CFTypeRef);
}

/// `kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little`: BGRX in memory.
const BGRX: u32 = 6 | (2 << 12);

/// Decodes the AV1 keyframe `packet` of a `width`x`height` video into a JPEG
/// `target_width` wide. `av1c` is the track's `av1C` record.
pub fn to_jpeg(packet: &[u8], av1c: &[u8], width: u32, height: u32, rotation: u16, target_width: u32) -> Result<Vec<u8>, String> {
    let avif = wrap(packet, av1c, width, height)?;
    // Turned on its side, the picture's height becomes the width asked for.
    let across = if matches!(rotation % 360, 90 | 270) { height } else { width };
    let longest = (width.max(height) as u64 * target_width as u64).div_ceil(across as u64).min(width.max(height) as u64) as i32;
    // SAFETY: every object is owned by a guard for as long as it's used, and
    // the context draws into `pixels`, which outlives it.
    unsafe {
        let data = CfGuard::new(CFDataCreate(null(), avif.as_ptr(), avif.len() as isize))?;
        let source = CfGuard::new(CGImageSourceCreateWithData(data.0, null()))?;
        let size = CfGuard::new(CFNumberCreate(null(), K_CF_NUMBER_SINT32_TYPE, (&raw const longest).cast()))?;
        let keys: [CFTypeRef; 2] = [kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceThumbnailMaxPixelSize];
        let values: [CFTypeRef; 2] = [kCFBooleanTrue, size.0];
        let options = CfGuard::new(CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            2,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast(),
        ))?;
        let image = CfGuard::new(CGImageSourceCreateThumbnailAtIndex(source.0, 0, options.0)).map_err(|_| "this macOS can't decode AV1 pictures")?;
        let (w, h) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err("unexpected AV1 picture size".into());
        }
        let mut pixels = vec![0u8; w * h * 4];
        {
            let space = CfGuard::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
            let context = CfGuard::new(CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, w * 4, space.0, BGRX))?;
            CGContextDrawImage(context.0, CGRect { x: 0.0, y: 0.0, width: w as f64, height: h as f64 }, image.0);
        }
        scale::bgra_to_scaled_jpeg(&pixels, w as u32, h as u32, w * 4, rotation, target_width)
    }
}

fn boxed(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(kind);
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// Wraps the keyframe in the boxes of an AVIF file.
fn wrap(packet: &[u8], av1c: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    if av1c.len() < 4 || packet.is_empty() || width == 0 || height == 0 {
        return Err("incomplete AV1 keyframe".into());
    }
    // A keyframe may leave its sequence header to the track's `av1C`.
    let own = sequence_header(packet);
    let header = own.or_else(|| sequence_header(&av1c[4..])).ok_or("no AV1 sequence header")?;
    let config: &[u8] = if own.is_some() { &[] } else { &av1c[4..] };

    let depth = if av1c[2] & 0x40 == 0 { 8 } else if av1c[2] & 0x20 == 0 { 10 } else { 12 };
    let mut props = vec![
        boxed(b"ispe", &[&[0; 4], &width.to_be_bytes(), &height.to_be_bytes()]),
        boxed(b"pixi", &[&[0, 0, 0, 0, 3, depth, depth, depth]]),
        boxed(b"av1C", &[av1c]),
    ];
    // Without colours given, ImageIO assumes standard definition's: say HD's
    // for HD video, as players do.
    if let Some(Colour::Unspecified { full_range }) = colour(header)
        && (width >= 1280 || height >= 720)
    {
        props.push(boxed(b"colr", &[b"nclx", &[0, 1, 0, 1, 0, 1, (full_range as u8) << 7]]));
    }
    let list: Vec<&[u8]> = props.iter().map(Vec::as_slice).collect();
    let mut uses = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 1, props.len() as u8];
    // The decoder configuration (the third) is marked as essential.
    uses.extend((1..=props.len() as u8).map(|i| if i == 3 { 0x80 | i } else { i }));
    let iprp = boxed(b"iprp", &[&boxed(b"ipco", &list), &boxed(b"ipma", &[&uses])]);

    let ftyp = boxed(b"ftyp", &[b"avif\0\0\0\0avifmif1miaf"]);
    let len = (config.len() + packet.len()) as u32;
    let meta = |at: u32| {
        boxed(b"meta", &[
            &[0; 4],
            &boxed(b"hdlr", &[&[0; 8], b"pict", &[0; 13]]),
            &boxed(b"pitm", &[&[0, 0, 0, 0, 0, 1]]),
            &boxed(b"iloc", &[&[0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 1], &at.to_be_bytes(), &len.to_be_bytes()]),
            &boxed(b"iinf", &[&[0, 0, 0, 0, 0, 1], &boxed(b"infe", &[&[2, 0, 0, 0, 0, 1, 0, 0], b"av01\0"])]),
            &iprp,
        ])
    };
    let at = ftyp.len() + meta(0).len() + 8;
    Ok([ftyp, meta(at as u32), boxed(b"mdat", &[config, packet])].concat())
}

/// The payload of the first sequence header OBU in `obus`.
fn sequence_header(mut obus: &[u8]) -> Option<&[u8]> {
    while let Some(&head) = obus.first() {
        let start = if head & 4 == 0 { 1 } else { 2 };
        // Without a size, the OBU runs to the end.
        let (size, start) = if head & 2 == 0 {
            (obus.len().checked_sub(start)?, start)
        } else {
            let (mut size, mut n) = (0usize, 0);
            loop {
                let byte = *obus.get(start + n)?;
                size |= ((byte & 0x7F) as usize) << (7 * n);
                n += 1;
                if byte & 0x80 == 0 {
                    break;
                }
                if n == 5 {
                    return None;
                }
            }
            (size, start + n)
        };
        let end = start.checked_add(size)?;
        let payload = obus.get(start..end)?;
        if (head >> 3) & 0xF == 1 {
            return Some(payload);
        }
        obus = &obus[end..];
    }
    None
}

#[derive(Debug, PartialEq)]
enum Colour {
    Given,
    Unspecified { full_range: bool },
}

struct Bits<'a>(&'a [u8], usize);

impl Bits<'_> {
    fn get(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | ((*self.0.get(self.1 / 8)? >> (7 - self.1 % 8)) & 1) as u32;
            self.1 += 1;
        }
        Some(v)
    }

    fn on(&mut self) -> Option<bool> {
        Some(self.get(1)? == 1)
    }
}

/// What a sequence header says about colours (AV1 specification, 5.5).
fn colour(header: &[u8]) -> Option<Colour> {
    let b = &mut Bits(header, 0);
    let profile = b.get(3)?;
    b.get(1)?; // still_picture
    let reduced = b.on()?;
    if reduced {
        b.get(5)?;
    } else {
        let (mut model, mut delay_bits) = (false, 0);
        if b.on()? {
            // timing_info: two 32-bit rates, then an optional uvlc.
            b.get(32)?;
            b.get(32)?;
            if b.on()? {
                let mut zeros = 0;
                while !b.on()? {
                    zeros += 1;
                }
                b.get(if zeros < 32 { zeros } else { 0 })?;
            }
            model = b.on()?;
            if model {
                delay_bits = b.get(5)? as usize + 1;
                b.get(32)?;
                b.get(10)?;
            }
        }
        let initial_delays = b.on()?;
        for _ in 0..=b.get(5)? {
            b.get(12)?;
            if b.get(5)? > 7 {
                b.get(1)?;
            }
            if model && b.on()? {
                b.get(delay_bits)?;
                b.get(delay_bits)?;
                b.get(1)?;
            }
            if initial_delays && b.on()? {
                b.get(4)?;
            }
        }
    }
    let (w, h) = (b.get(4)? as usize + 1, b.get(4)? as usize + 1);
    b.get(w)?;
    b.get(h)?;
    if !reduced && b.on()? {
        b.get(7)?;
    }
    b.get(3)?; // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter
    if !reduced {
        b.get(4)?; // enable_interintra_compound, _masked_compound, _warped_motion, _dual_filter
        let order_hint = b.on()?;
        if order_hint {
            b.get(2)?; // enable_jnt_comp, enable_ref_frame_mvs
        }
        // Screen content tools: chosen per frame, or on or off for all.
        let screen = b.on()? || b.on()?;
        if screen && !b.on()? {
            b.get(1)?; // seq_force_integer_mv
        }
        if order_hint {
            b.get(3)?;
        }
    }
    b.get(3)?; // enable_superres, enable_cdef, enable_restoration
    let deep = b.on()?;
    if profile == 2 && deep {
        b.get(1)?; // twelve_bit
    }
    if profile != 1 {
        b.get(1)?; // mono_chrome
    }
    // Primaries, transfer and matrix; 2 is "unspecified".
    if b.on()? && b.get(24)? & 0xFF != 2 {
        return Some(Colour::Given);
    }
    Some(Colour::Unspecified { full_range: b.on()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sequence headers written by SVT-AV1, in their OBUs.
    const UNSPECIFIED: &[u8] = &[0x12, 0, 0x0A, 0x0C, 2, 0, 0, 0x0D, 0x66, 0x27, 0xFB, 0x38, 0xD5, 0xF3, 0, 0x80, 0x32, 1, 0];
    const BT709: &[u8] = &[0x12, 0, 0x0A, 0x0F, 2, 0, 0, 0x0D, 0x66, 0x27, 0xFB, 0x38, 0xD5, 0xF3, 0x20, 0x20, 0x20, 0x30, 0x80, 0x32, 1, 0];

    #[test]
    fn reads_whether_a_sequence_header_gives_colours() {
        assert_eq!(colour(sequence_header(UNSPECIFIED).unwrap()), Some(Colour::Unspecified { full_range: false }));
        assert_eq!(colour(sequence_header(BT709).unwrap()), Some(Colour::Given));
        for data in [UNSPECIFIED, BT709] {
            for cut in 0..14 {
                let _ = sequence_header(&data[..cut]).map(colour);
            }
        }
        assert_eq!(sequence_header(&[0x0A, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]), None);
    }

    #[test]
    fn wraps_a_keyframe_with_the_picture_where_the_boxes_say() {
        let av1c = [&[0x81, 0x08, 0x0C, 0][..], &UNSPECIFIED[2..16]].concat();
        // With its own sequence header, and with the one from `av1C`.
        for (packet, config) in [(UNSPECIFIED, &[][..]), (&UNSPECIFIED[16..], &av1c[4..])] {
            let file = wrap(packet, &av1c, 1920, 1080).unwrap();
            let iloc = file.windows(4).position(|w| w == b"iloc").unwrap();
            let number = |at: usize| u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            let (at, len) = (number(iloc + 18), number(iloc + 22));
            assert_eq!(file[at..at + len], [config, packet].concat());
            assert_eq!(at + len, file.len());
            assert!(file.windows(4).any(|w| w == b"nclx"));
        }
        assert!(!wrap(BT709, &av1c, 1920, 1080).unwrap().windows(4).any(|w| w == b"nclx"));
        assert!(!wrap(UNSPECIFIED, &av1c, 640, 360).unwrap().windows(4).any(|w| w == b"nclx"));
        assert!(wrap(&[], &av1c, 1920, 1080).is_err());
        assert!(wrap(&[0x32, 1, 0], &av1c[..4], 1920, 1080).is_err());
    }

    /// Engine-integration test, like `preview_it_…` in the parent module.
    #[test]
    #[ignore = "needs FFmpeg; run via engine-tests.yml or REVLC_TEST_FFMPEG=... cargo test -- --ignored preview_it"]
    fn preview_it_decodes_av1() {
        let ffmpeg = std::env::var_os("REVLC_TEST_FFMPEG").map(std::path::PathBuf::from).or_else(crate::keyframes::ffmpeg).expect("FFmpeg");
        let dir = std::env::temp_dir().join(format!("revlc-preview-decodes-av1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Six seconds of green, then six of blue.
        let source = ["-f", "lavfi", "-i", "color=c=green:s=640x360:d=6:r=25", "-f", "lavfi", "-i", "color=c=blue:s=640x360:d=6:r=25"];
        let join = ["-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0,format=yuv420p[v]", "-map", "[v]"];
        let kinds: &[(&str, &[&str])] = &[
            ("av1.mkv", &["-c:v", "libsvtav1", "-g", "20"]),
            ("av1.mp4", &["-c:v", "libsvtav1", "-g", "20"]),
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
