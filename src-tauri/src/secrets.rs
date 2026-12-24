//! Where the OpenSubtitles login is kept: the Keychain on macOS, Credential
//! Manager on Windows. Linux has no store that's always there, so it's a
//! file in the app's data folder that only the user can read.

use std::path::Path;

/// Debug builds keep their own, so trying things out can't touch the real one.
#[cfg(any(target_os = "macos", windows))]
const NAME: &str = if cfg!(debug_assertions) { "ReVLC OpenSubtitles (debug)" } else { "ReVLC OpenSubtitles" };

/// What the system calls the place, for messages.
pub const PLACE: &str = if cfg!(target_os = "macos") {
    "the Keychain"
} else if cfg!(windows) {
    "Credential Manager"
} else {
    "ReVLC's data folder"
};

/// The saved secret, `None` if there isn't one. May wait for the user to
/// allow it (macOS asks after an update), so not on the main thread.
pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
    // Tests keep it in memory only: nothing of theirs goes in the user's Keychain.
    if cfg!(test) { Ok(None) } else { system::read(data_dir) }
}

/// Saves the secret, or with `None` removes it.
pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
    if cfg!(test) { Ok(()) } else { system::write(data_dir, secret) }
}

#[cfg(target_os = "macos")]
mod system {
    use std::path::Path;

    use security_framework::base::Error;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    use super::NAME;

    const ACCOUNT: &str = "login";
    /// errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    pub fn read(_: &Path) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(NAME, ACCOUNT) {
            Ok(secret) => Ok(Some(secret)),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(_: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        let done: Result<(), Error> = match secret {
            Some(secret) => set_generic_password(NAME, ACCOUNT, secret),
            None => delete_generic_password(NAME, ACCOUNT),
        };
        match done {
            Err(e) if secret.is_none() && e.code() == NOT_FOUND => Ok(()),
            done => done.map_err(|e| e.to_string()),
        }
    }
}

#[cfg(windows)]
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

#[cfg(not(any(target_os = "macos", windows)))]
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
        let Some(secret) = secret else {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        };
        let save = || {
            std::fs::create_dir_all(data_dir)?;
            // Made anew each time, so it never has looser permissions.
            let tmp = data_dir.join(format!("{FILE}.tmp"));
            let _ = std::fs::remove_file(&tmp);
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            file.write_all(secret)?;
            std::fs::rename(&tmp, &path)
        };
        save().map_err(|e: std::io::Error| e.to_string())
    }
}
