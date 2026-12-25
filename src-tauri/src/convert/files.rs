//! Writing media files the user keeps: safe names, a hidden temporary file
//! that only takes its real name once complete, and the space on the disk.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// `name` as a file name every system takes, without an extension.
pub fn safe_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c };
        // The longest name most file systems take is 255 bytes (or UTF-16
        // units), and an extension and a number still have to fit.
        if out.len() + c.len_utf8() > 180 {
            break;
        }
        out.push(c);
    }
    // A leading dot hides the file, and Windows drops trailing dots and spaces.
    let out = out.trim().trim_start_matches('.').trim_end_matches(['.', ' ']).trim_start();
    let device = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
    match out {
        "" => "video".into(),
        _ if reserved => format!("_{out}"),
        _ => out.to_string(),
    }
}

/// Reserves a hidden temporary file in `dir` for the output to be written to.
/// Making it here also finds out whether the folder can be written to.
pub fn temporary(dir: &Path) -> Result<PathBuf, String> {
    let path = dir.join(format!(".revlc-{}.part", uuid::Uuid::new_v4().simple()));
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => Ok(path),
        Err(e) => Err(folder_error(dir, &e)),
    }
}

/// Deletes temporary files a crash or a power cut left in `dir`. A day old,
/// so not one that another copy of ReVLC is writing.
pub fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = name.strip_prefix(".revlc-").and_then(|n| n.strip_suffix(".part")).is_some_and(|id| uuid::Uuid::try_parse(id).is_ok());
        let old = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 24 * 3600));
        if ours && old() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The user's folder for videos: Movies on macOS, Videos elsewhere. Made if
/// it's missing, as no one chose it.
pub fn videos(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    let dir = app.path().video_dir().or_else(|_| app.path().home_dir()).map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(&dir);
    Ok(dir)
}

/// Whether files can be made in `dir`.
pub fn check_folder(dir: &Path) -> Result<(), String> {
    temporary(dir).map(|path| {
        let _ = std::fs::remove_file(path);
    })
}

fn folder_error(dir: &Path, e: &std::io::Error) -> String {
    let dir = dir.display();
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => format!("The folder {dir} doesn't exist"),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => format!("You can't save files in {dir}. Choose another folder."),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => format!("There's no space left on the disk with {dir}"),
        _ => format!("Can't save in {dir}: {e}"),
    }
}

/// Gives the finished `from` its name: `stem.ext`, or `stem (2).ext` and so
/// on if there is one already. Never replaces a file: the name is taken by
/// making an empty file, which fails if it exists, and that is replaced.
pub fn place(from: &Path, dir: &Path, stem: &str, ext: &str) -> Result<PathBuf, String> {
    for n in 1..10_000 {
        let to = dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") });
        match OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists || to.exists() => continue,
            Err(e) => return Err(folder_error(dir, &e)),
        }
        return match std::fs::rename(from, &to) {
            Ok(()) => Ok(to),
            Err(e) => {
                let _ = std::fs::remove_file(&to);
                Err(folder_error(dir, &e))
            }
        };
    }
    Err(format!("There are too many files named {stem} in {}", dir.display()))
}

/// Bytes the user can still write to the disk `dir` is on, if it says.
#[cfg(unix)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends in a NUL, and statvfs fills `stat` when it returns 0.
    unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        let stat = stat.assume_init();
        // The fields' types differ between macOS and Linux.
        #[allow(clippy::unnecessary_cast)]
        Some(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
}

#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `path` ends in a NUL, and only `free` is asked for.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(free)
}

/// Shows a file in Finder or Explorer, or its folder on Linux.
pub fn reveal(path: &Path) {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "macos")]
    command.arg("-R").arg(path);
    #[cfg(windows)]
    let mut command = Command::new("explorer");
    // Explorer only takes the path quoted on its own, after the comma.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut command, format!("/select,\"{}\"", path.display()));
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(target_os = "linux")]
    command.arg(path.parent().unwrap_or(path));
    let _ = command.spawn();
}

/// "1.2 GB", as Finder and the web count them.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_everywhere() {
        assert_eq!(safe_name("Big Buck Bunny"), "Big Buck Bunny");
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name(r#"C:\a<b>|"c"?*"#), "C__a_b___c___");
        assert_eq!(safe_name(" ..hidden.. "), "hidden");
        assert_eq!(safe_name("\n"), "_");
        assert_eq!(safe_name("..."), "video");
        assert_eq!(safe_name("con"), "_con");
        assert_eq!(safe_name("LPT1.live"), "_LPT1.live");
        assert_eq!(safe_name("Console"), "Console");
        assert!(safe_name(&"日本".repeat(200)).len() <= 180);
    }

    #[test]
    fn never_replaces_a_file() {
        let dir = std::env::temp_dir().join(format!("revlc-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, name) in ["a.mp4", "a (2).mp4", "a (3).mp4"].iter().enumerate() {
            let part = temporary(&dir).unwrap();
            std::fs::write(&part, [i as u8]).unwrap();
            assert_eq!(place(&part, &dir, "a", "mp4").unwrap(), dir.join(name));
            assert!(!part.exists());
        }
        assert_eq!(std::fs::read(dir.join("a.mp4")).unwrap(), [0]);
        // A temporary file that's gone doesn't leave an empty one behind.
        assert!(place(&dir.join("gone"), &dir, "b", "mp4").is_err());
        assert!(!dir.join("b.mp4").exists());
        assert!(free_space(&dir).unwrap() > 0);
        assert!(check_folder(&dir.join("missing")).unwrap_err().contains("doesn't exist"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!([size_text(1), size_text(2_500_000), size_text(1_250_000_000)], ["1 KB", "2 MB", "1.2 GB"]);
    }
}
