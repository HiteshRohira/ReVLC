//! Where the OpenSubtitles login is kept: Credential Manager on Windows,
//! elsewhere a file in the app's data folder (`opensubtitles-login`, mode
//! `0600`) that only the user can read. Not the Keychain on macOS: it knows
//! an app by its signature, and ReVLC's is new in every version, so macOS
//! would ask for the user's Mac password after each update. Linux has no
//! store that's always there.

use std::path::Path;

/// Debug builds keep their own, so trying things out can't touch the real one.
#[cfg(windows)]
const NAME: &str = if cfg!(debug_assertions) { "ReVLC OpenSubtitles (debug)" } else { "ReVLC OpenSubtitles" };

/// What the system calls the place, for messages.
pub const PLACE: &str = if cfg!(windows) { "Credential Manager" } else { "ReVLC's data folder" };

/// The saved secret, `None` if there isn't one.
pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
    // Tests keep it in memory only: nothing of theirs is saved with the user's.
    #[cfg(test)]
    return store::read(data_dir);
    #[cfg(not(test))]
    system::read(data_dir)
}

/// Saves the secret, or with `None` removes it.
pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
    #[cfg(test)]
    return store::write(data_dir, secret);
    #[cfg(not(test))]
    system::write(data_dir, secret)
}

#[cfg(test)]
mod store {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    fn map() -> &'static Mutex<HashMap<PathBuf, Vec<u8>>> {
        static MAP: OnceLock<Mutex<HashMap<PathBuf, Vec<u8>>>> = OnceLock::new();
        MAP.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        Ok(map().lock().unwrap_or_else(|e| e.into_inner()).get(data_dir).cloned())
    }

    pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        let mut map = map().lock().unwrap_or_else(|e| e.into_inner());
        match secret {
            Some(bytes) => {
                map.insert(data_dir.to_path_buf(), bytes.to_vec());
            }
            None => {
                map.remove(data_dir);
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod system {
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    use super::NAME;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn last_error() -> String {
        std::io::Error::last_os_error().to_string()
    }

    pub fn read(_: &Path) -> Result<Option<Vec<u8>>, String> {
        let name = wide(NAME);
        let mut found: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `name` ends in a null and outlives the call; `found` is only read if it succeeds.
        unsafe {
            if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND { Ok(None) } else { Err(last_error()) };
            }
            let credential = &*found;
            let secret = if credential.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found.cast());
            Ok(Some(secret))
        }
    }

    pub fn write(_: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        let mut name = wide(NAME);
        let Some(secret) = secret else {
            // SAFETY: `name` ends in a null and outlives the call.
            unsafe {
                if CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 && GetLastError() != ERROR_NOT_FOUND {
                    return Err(last_error());
                }
            }
            return Ok(());
        };
        if secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err("the login is too long to save".into());
        }
        let mut user = wide("login");
        let mut blob = secret.to_vec();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: everything `credential` points to outlives the call, which copies it.
        if unsafe { CredWriteW(&credential, 0) } == 0 { Err(last_error()) } else { Ok(()) }
    }
}

#[cfg(not(windows))]
mod system {
    use std::io::Write;
    use std::path::Path;

    const FILE: &str = "opensubtitles-login";

    pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(data_dir.join(FILE)) {
            Ok(secret) => Ok(Some(secret)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = data_dir.join(FILE);
        let tmp = data_dir.join(format!("{FILE}.tmp"));
        let Some(secret) = secret else {
            let _ = std::fs::remove_file(&tmp);
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        };
        let save = || {
            std::fs::create_dir_all(data_dir)?;
            // Made anew each time, so it never has looser permissions.
            let _ = std::fs::remove_file(&tmp);
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            if let Err(e) = file.write_all(secret) {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            drop(file);
            if let Err(e) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            Ok(())
        };
        save().map_err(|e: std::io::Error| e.to_string())
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::system;

    #[test]
    fn unix_secret_file_is_user_only_and_removed_on_clear() {
        let dir = std::env::temp_dir().join(format!("revlc-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(system::read(&dir).unwrap(), None);
        system::write(&dir, Some(b"secret-payload")).unwrap();
        let path = dir.join("opensubtitles-login");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(system::read(&dir).unwrap().as_deref(), Some(&b"secret-payload"[..]));

        system::write(&dir, None).unwrap();
        assert!(!path.exists());
        assert_eq!(system::read(&dir).unwrap(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
