//! Copies of pictures from the web, for what an extension shows and for what
//! it plays: posters, stills and logos.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{Player, Res, links, web};

const MAX_PICTURE: usize = 20 * 1024 * 1024;
/// Pictures over this are saved smaller.
const BIG_PICTURE: usize = 700 * 1024;
const PICTURE_SIZE: u32 = 1600;
/// How long pictures are kept.
const KEEP_PICTURES: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Where a copy of a picture on the web is, fetching it the first time. The
/// page itself can't load pictures from the web.
#[tauri::command]
pub async fn web_picture(player: Player, url: String) -> Result<Option<String>, String> {
    let dir = player.shared()?.thumbs_dir.clone();
    static PRUNED: OnceLock<()> = OnceLock::new();
    PRUNED.get_or_init(|| {
        let dir = dir.clone();
        let _ = std::thread::Builder::new().name("pictures-prune".into()).spawn(move || prune(&dir));
    });
    picture(&dir, url).await
}

/// Where [`picture`] keeps its copy of `url`.
pub fn picture_kept(thumbs_dir: &Path, url: &str) -> PathBuf {
    picture_file(thumbs_dir, &sized(url))
}

/// TMDB's originals are many times the size they're shown at.
fn sized(url: &str) -> String {
    if url.contains("//image.tmdb.org/") { url.replace("/t/p/original/", "/t/p/w1280/") } else { url.into() }
}

pub async fn picture(thumbs_dir: &Path, url: String) -> Result<Option<String>, String> {
    // Scalable pictures aren't drawn: they can hold more than a picture.
    if !web::is_http(&url) || url.split(['?', '#']).next().is_some_and(|u| u.to_ascii_lowercase().ends_with(".svg")) {
        return Ok(None);
    }
    let url = sized(&url);
    let out = picture_file(thumbs_dir, &url);
    let there = out.clone();
    let path = out.to_string_lossy().into_owned();
    let exists = tauri::async_runtime::spawn_blocking(move || there.exists()).await.map_err(|e| e.to_string())?;
    if exists {
        return Ok(Some(path));
    }
    let bytes = web::fetch(&url, MAX_PICTURE).await?;
    let saved = tauri::async_runtime::spawn_blocking(move || save_picture(&bytes, &out).is_ok() || out.exists()).await.map_err(|e| e.to_string())?;
    Ok(saved.then_some(path))
}

fn picture_file(thumbs_dir: &Path, url: &str) -> PathBuf {
    thumbs_dir.join(format!("web-{}", links::hashed(url)))
}

/// Saves a picture as it came, or smaller if it's big.
fn save_picture(bytes: &[u8], out: &Path) -> Res {
    let webp = bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP";
    let (jpeg, png) = (bytes.starts_with(&[0xff, 0xd8, 0xff]), bytes.starts_with(b"\x89PNG"));
    if !(jpeg || png || webp) {
        return Err("not a picture".into());
    }
    let smaller = if bytes.len() > BIG_PICTURE && !webp { Some(shrink(bytes, png)?) } else { None };
    std::fs::create_dir_all(out.parent().unwrap_or(out)).map_err(|e| e.to_string())?;
    // Under another name first, so half a picture is never shown.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = out.with_extension(format!("tmp{nanos}"));
    std::fs::write(&tmp, smaller.as_deref().unwrap_or(bytes)).and_then(|()| std::fs::rename(&tmp, out)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn shrink(bytes: &[u8], png: bool) -> Result<Vec<u8>, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    // A small file can claim to be an enormous picture.
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(8_000), Some(8_000), Some(256 * 1024 * 1024));
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| e.to_string())?;
    let picture = if picture.width().max(picture.height()) > PICTURE_SIZE { picture.thumbnail(PICTURE_SIZE, PICTURE_SIZE) } else { picture };
    let mut out = Cursor::new(Vec::new());
    // Logos are see-through, which JPEG can't be.
    let written = if png { picture.write_to(&mut out, image::ImageFormat::Png) } else { picture.to_rgb8().write_to(&mut out, image::ImageFormat::Jpeg) };
    written.map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Removes pictures that haven't been fetched for a while.
fn prune(thumbs_dir: &Path) {
    for file in std::fs::read_dir(thumbs_dir).into_iter().flatten().flatten() {
        let old = || file.metadata().ok()?.modified().ok()?.elapsed().ok();
        if file.file_name().to_string_lossy().starts_with("web-") && old().is_some_and(|age| age > KEEP_PICTURES) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}
