//! Where the OpenSubtitles login is kept: Credential Manager on Windows, the
//! Keychain on macOS, and on Linux the system keyring (GNOME Keyring, KWallet
//! or whatever else answers as the Secret Service).
//!
//! The Keychain is used through Apple's `security` tool. Used directly, it
//! knows an app by its signature, and ReVLC's is new in every version, so
//! macOS would ask for the user's Mac password after each update.
//!
//! Not every Linux has a keyring, or an unlocked one. Without, the login goes
//! in a file in the app's data folder that only the user can read
//! (`opensubtitles-login`, mode `0600`). ReVLC 1.0.0 used that file on macOS
//! too: what's in it moves to the system's store when it's next read.

use std::path::Path;

/// Debug builds keep their own, so trying things out can't touch the real one.
const NAME: &str = if cfg!(debug_assertions) { "ReVLC OpenSubtitles (debug)" } else { "ReVLC OpenSubtitles" };

/// What the system calls the place a login is kept or would be, for messages.
pub fn place(data_dir: &Path) -> &'static str {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let _ = data_dir;
        if cfg!(windows) { "Credential Manager" } else { "the Keychain" }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    if cfg!(test) || data_dir.join(system::FILE).exists() || !keyring::usable() { "ReVLC's data folder" } else { "the system keyring" }
}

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
pub use store::fail;

#[cfg(test)]
mod store {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    fn map() -> &'static Mutex<HashMap<PathBuf, Vec<u8>>> {
        static MAP: OnceLock<Mutex<HashMap<PathBuf, Vec<u8>>>> = OnceLock::new();
        MAP.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn failing() -> &'static Mutex<HashSet<PathBuf>> {
        static FAILING: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
        FAILING.get_or_init(Mutex::default)
    }

    /// Has the folder's secret be out of reach, as in a locked Keychain.
    pub fn fail(data_dir: &Path, fails: bool) {
        let mut failing = failing().lock().unwrap();
        if fails { failing.insert(data_dir.into()) } else { failing.remove(data_dir) };
    }

    fn check(data_dir: &Path) -> Result<(), String> {
        if failing().lock().unwrap().contains(data_dir) { Err("locked".into()) } else { Ok(()) }
    }

    pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        check(data_dir)?;
        Ok(map().lock().unwrap_or_else(|e| e.into_inner()).get(data_dir).cloned())
    }

    pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        check(data_dir)?;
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
#[cfg_attr(test, allow(dead_code))]
mod system {
    use std::io::{ErrorKind, Write};
    use std::path::Path;

    pub const FILE: &str = "opensubtitles-login";

    /// The system's own store. Each data folder has its own secret in it.
    pub trait Store {
        fn get(&self, data_dir: &Path) -> Result<Option<Vec<u8>>, String>;
        fn put(&self, data_dir: &Path, secret: &[u8]) -> Result<(), String>;
        fn remove(&self, data_dir: &Path) -> Result<(), String>;
        /// Whether the file is used when the store can't be.
        fn or_file(&self) -> bool;
    }

    #[cfg(target_os = "macos")]
    const STORE: super::keychain::Keychain = super::keychain::Keychain;
    #[cfg(not(target_os = "macos"))]
    const STORE: super::keyring::Keyring = super::keyring::Keyring;

    pub fn read(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        read_from(&STORE, data_dir)
    }

    pub fn write(data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        write_to(&STORE, data_dir, secret)
    }

    /// The file is only there if it's newer than what's in the store, so it
    /// goes first. Moves it to the store if that works by now.
    pub fn read_from(store: &impl Store, data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        let Some(secret) = read_file(data_dir)? else { return store.get(data_dir) };
        let moved = store.put(data_dir, &secret).and_then(|()| remove_file(data_dir));
        if let Err(e) = moved {
            eprintln!("revlc: the OpenSubtitles login stays in its file: {e}");
        }
        Ok(Some(secret))
    }

    pub fn write_to(store: &impl Store, data_dir: &Path, secret: Option<&[u8]>) -> Result<(), String> {
        let Some(secret) = secret else {
            // Both, even if one fails.
            let file = remove_file(data_dir);
            return store.remove(data_dir).and(file);
        };
        match store.put(data_dir, secret) {
            Ok(()) => remove_file(data_dir),
            Err(e) if store.or_file() => {
                eprintln!("revlc: no keyring for the OpenSubtitles login, so it's kept in a file: {e}");
                write_file(data_dir, secret).map_err(|e| e.to_string())
            }
            Err(e) => Err(e),
        }
    }

    fn read_file(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(data_dir.join(FILE)) {
            Ok(secret) => Ok(Some(secret)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn remove_file(data_dir: &Path) -> Result<(), String> {
        let _ = std::fs::remove_file(data_dir.join(format!("{FILE}.tmp")));
        match std::fs::remove_file(data_dir.join(FILE)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn write_file(data_dir: &Path, secret: &[u8]) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = data_dir.join(format!("{FILE}.tmp"));
        std::fs::create_dir_all(data_dir)?;
        // Made anew each time, so it never has looser permissions.
        let _ = std::fs::remove_file(&tmp);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        let written = file.write_all(secret);
        drop(file);
        let saved = written.and_then(|()| std::fs::rename(&tmp, data_dir.join(FILE)));
        if saved.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        saved
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod keychain {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{NAME, system::Store};

    const TOOL: &str = "/usr/bin/security";
    /// What `security` ends with when there's no such item.
    const NOT_FOUND: i32 = 44;
    /// What it ends with when the user cancels unlocking the Keychain, or
    /// doesn't know its password.
    const REFUSALS: [i32; 2] = [128, 51];
    /// That happened: they're not asked again until ReVLC restarts.
    static REFUSED: AtomicBool = AtomicBool::new(false);
    /// The longest line `security -i` takes; it cuts off the rest.
    const LONGEST: usize = 4000;

    pub struct Keychain;

    fn failed(out: &Output) -> String {
        format!("security: {} ({})", String::from_utf8_lossy(&out.stderr).trim(), out.status)
    }

    fn run(command: &str, data_dir: &Path) -> Command {
        let mut security = Command::new(TOOL);
        security.args([command, "-s", NAME, "-a"]).arg(data_dir).stdin(Stdio::null());
        security
    }

    /// For a line given to `security -i`.
    fn quoted(s: &str) -> String {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// The login, which is JSON, in plain ASCII: `security` shows anything
    /// else in hexadecimal, and doesn't say so.
    fn ascii(json: &str) -> String {
        let mut out = String::new();
        for c in json.chars() {
            if c.is_ascii() && c != '\u{7f}' {
                out.push(c);
            } else {
                out.extend(c.encode_utf16(&mut [0; 2]).iter().map(|unit| format!("\\u{unit:04x}")));
            }
        }
        out
    }

    impl Store for Keychain {
        fn get(&self, data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
            if REFUSED.load(Ordering::Relaxed) {
                return Err("the Keychain is locked".into());
            }
            let out = run("find-generic-password", data_dir).arg("-w").output().map_err(|e| e.to_string())?;
            if out.status.code().is_some_and(|code| REFUSALS.contains(&code)) {
                REFUSED.store(true, Ordering::Relaxed);
            }
            if out.status.code() == Some(NOT_FOUND) {
                return Ok(None);
            }
            if !out.status.success() {
                return Err(failed(&out));
            }
            // As it was saved (see `ascii`), with a line break after it.
            let text = out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout);
            Ok(Some(text.to_vec()))
        }

        fn put(&self, data_dir: &Path, secret: &[u8]) -> Result<(), String> {
            let secret = ascii(std::str::from_utf8(secret).map_err(|e| e.to_string())?);
            if secret.contains(|c: char| c.is_ascii_control()) {
                return Err("the login can't be given to the Keychain".into());
            }
            let folder = data_dir.to_str().filter(|f| !f.contains(['\n', '\r'])).ok_or("the data folder's name can't be used")?;
            // Through its input: other programs can see what one is started with.
            let line = format!("add-generic-password -U -s {} -a {} -w {}\n", quoted(NAME), quoted(folder), quoted(&secret));
            if line.len() > LONGEST {
                return Err("the login is too long to save".into());
            }
            let mut security = Command::new(TOOL)
                .arg("-i")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let sent = security.stdin.take().map_or(Ok(()), |mut input| input.write_all(line.as_bytes()));
            let out = security.wait_with_output().map_err(|e| e.to_string())?;
            sent.map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(failed(&out));
            }
            // So it's unlocked.
            REFUSED.store(false, Ordering::Relaxed);
            match self.get(data_dir)? {
                Some(kept) if kept == secret.as_bytes() => Ok(()),
                _ => Err("the Keychain didn't keep the login".into()),
            }
        }

        fn remove(&self, data_dir: &Path) -> Result<(), String> {
            let out = run("delete-generic-password", data_dir).output().map_err(|e| e.to_string())?;
            if out.status.success() || out.status.code() == Some(NOT_FOUND) { Ok(()) } else { Err(failed(&out)) }
        }

        fn or_file(&self) -> bool {
            false
        }
    }
}

/// The Secret Service, over the user's own D-Bus.
#[cfg(not(any(windows, target_os = "macos")))]
#[cfg_attr(test, allow(dead_code))]
mod keyring {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use zbus::blocking::{Connection, Proxy, connection};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    use super::{NAME, system::Store};

    const SERVICE: &str = "org.freedesktop.secrets";
    const ROOT: &str = "/org/freedesktop/secrets";
    /// How long the service may take to answer, so one that hangs can't hold ReVLC up.
    const ANSWER: Duration = Duration::from_secs(5);
    /// How long the user may take to unlock the keyring.
    const UNLOCK: Duration = Duration::from_secs(120);

    /// The user didn't unlock the keyring: they're not asked again until ReVLC restarts.
    static REFUSED: AtomicBool = AtomicBool::new(false);

    /// The session it's for, parameters, the secret and its type.
    type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

    pub struct Keyring;

    fn connect() -> zbus::Result<Connection> {
        connection::Builder::session()?.method_timeout(ANSWER).build()
    }

    fn at<'a>(bus: &Connection, path: &'a str, interface: &'a str) -> zbus::Result<Proxy<'a>> {
        // Nothing cached: each is asked one thing.
        zbus::blocking::proxy::Builder::new(bus)
            .destination(SERVICE)?
            .path(path)?
            .interface(interface)?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
    }

    fn service(bus: &Connection) -> zbus::Result<Proxy<'static>> {
        at(bus, ROOT, "org.freedesktop.Secret.Service")
    }

    /// Secrets cross the user's own bus as they are, which only their
    /// programs can read, and those can ask for the secret as well.
    fn session(bus: &Connection) -> zbus::Result<OwnedObjectPath> {
        let (_, session): (OwnedValue, OwnedObjectPath) = service(bus)?.call("OpenSession", &("plain", Value::from("")))?;
        Ok(session)
    }

    /// The keyring new secrets go in, if it's there and unlocked.
    fn unlocked(bus: &Connection) -> Result<OwnedObjectPath, String> {
        let keyring: OwnedObjectPath = service(bus).and_then(|s| s.call("ReadAlias", &("default",))).map_err(|e| e.to_string())?;
        if keyring.as_str() == "/" {
            return Err("there's no default keyring".into());
        }
        let locked: bool = at(bus, keyring.as_str(), "org.freedesktop.Secret.Collection").and_then(|k| k.get_property("Locked")).map_err(|e| e.to_string())?;
        if locked { Err("the keyring is locked".into()) } else { Ok(keyring) }
    }

    /// Whether a login can be saved in the keyring now.
    pub fn usable() -> bool {
        connect().is_ok_and(|bus| unlocked(&bus).is_ok())
    }

    /// The folder's items: the ones that can be read, and the locked ones.
    fn find(bus: &Connection, data_dir: &Path) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)> {
        let folder = data_dir.to_string_lossy();
        service(bus)?.call("SearchItems", &(attributes(&folder),))
    }

    fn attributes(folder: &str) -> HashMap<&str, &str> {
        HashMap::from([("application", NAME), ("folder", folder)])
    }

    /// Has the system ask the user to unlock `items`.
    fn unlock(bus: &Connection, items: &[OwnedObjectPath]) -> Result<(), String> {
        if REFUSED.load(Ordering::Relaxed) {
            return Err("the keyring is locked".into());
        }
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = service(bus).and_then(|s| s.call("Unlock", &(items,))).map_err(|e| e.to_string())?;
        if prompt.as_str() == "/" {
            return Ok(());
        }
        let (tell, done) = mpsc::channel();
        let (asking, path) = (bus.clone(), prompt.clone());
        std::thread::spawn(move || {
            let asked = || -> zbus::Result<bool> {
                let prompt = at(&asking, path.as_str(), "org.freedesktop.Secret.Prompt")?;
                // Listening first, or a quick answer would be missed.
                let mut answers = prompt.receive_signal("Completed")?;
                prompt.call::<_, _, ()>("Prompt", &("",))?;
                let Some(answer) = answers.next() else { return Ok(false) };
                let (dismissed, _): (bool, OwnedValue) = answer.body().deserialize()?;
                Ok(!dismissed)
            };
            let _ = tell.send(asked().map_err(|e| e.to_string()));
        });
        let answer = done.recv_timeout(UNLOCK);
        if matches!(answer, Ok(Ok(true))) {
            return Ok(());
        }
        REFUSED.store(true, Ordering::Relaxed);
        if answer.is_err() {
            // Nobody's there. This ends the thread as well.
            let _ = at(bus, prompt.as_str(), "org.freedesktop.Secret.Prompt").and_then(|p| p.call::<_, _, ()>("Dismiss", &()));
        }
        Err(match answer {
            Ok(Err(e)) => e,
            _ => "the keyring wasn't unlocked".into(),
        })
    }

    impl Store for Keyring {
        fn get(&self, data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
            let bus = connect().map_err(|e| e.to_string())?;
            let (mut open, locked) = find(&bus, data_dir).map_err(|e| e.to_string())?;
            if open.is_empty() && !locked.is_empty() {
                unlock(&bus, &locked)?;
                open = locked;
            }
            let Some(item) = open.first() else { return Ok(None) };
            let secret = || -> zbus::Result<Secret> { at(&bus, item.as_str(), "org.freedesktop.Secret.Item")?.call("GetSecret", &(session(&bus)?,)) };
            secret().map(|s| Some(s.2)).map_err(|e| e.to_string())
        }

        fn put(&self, data_dir: &Path, secret: &[u8]) -> Result<(), String> {
            let bus = connect().map_err(|e| e.to_string())?;
            let keyring = unlocked(&bus)?;
            let folder = data_dir.to_string_lossy();
            let create = || -> zbus::Result<OwnedObjectPath> {
                let about = HashMap::from([
                    ("org.freedesktop.Secret.Item.Label", Value::from(NAME)),
                    ("org.freedesktop.Secret.Item.Attributes", Value::from(attributes(&folder))),
                ]);
                let secret: Secret = (session(&bus)?, Vec::new(), secret.to_vec(), "application/json".into());
                // In place of the one with the same attributes.
                let (item, _): (OwnedObjectPath, OwnedObjectPath) =
                    at(&bus, keyring.as_str(), "org.freedesktop.Secret.Collection")?.call("CreateItem", &(about, secret, true))?;
                Ok(item)
            };
            match create().map_err(|e| e.to_string())?.as_str() {
                // It wants to ask the user something first.
                "/" => Err("the keyring can't be used without asking".into()),
                _ => Ok(()),
            }
        }

        fn remove(&self, data_dir: &Path) -> Result<(), String> {
            // Without a keyring there's nothing in it.
            let Ok(bus) = connect() else { return Ok(()) };
            let (mut items, locked) = match find(&bus, data_dir) {
                Ok(found) => found,
                Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" => return Ok(()),
                Err(e) => return Err(e.to_string()),
            };
            if !locked.is_empty() {
                unlock(&bus, &locked)?;
                items.extend(locked);
            }
            for item in &items {
                let prompt: OwnedObjectPath =
                    at(&bus, item.as_str(), "org.freedesktop.Secret.Item").and_then(|i| i.call("Delete", &())).map_err(|e| e.to_string())?;
                if prompt.as_str() != "/" {
                    return Err("the keyring didn't remove the login".into());
                }
            }
            Ok(())
        }

        fn or_file(&self) -> bool {
            true
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::system::{self, FILE, Store};

    /// A store that can be made to stop working.
    struct Fake {
        works: Cell<bool>,
        or_file: bool,
        kept: RefCell<Option<Vec<u8>>>,
    }

    impl Fake {
        fn new(works: bool, or_file: bool) -> Self {
            Self { works: Cell::new(works), or_file, kept: RefCell::default() }
        }

        fn check(&self) -> Result<(), String> {
            if self.works.get() { Ok(()) } else { Err("locked".into()) }
        }
    }

    impl Store for Fake {
        fn get(&self, _: &Path) -> Result<Option<Vec<u8>>, String> {
            self.check().map(|()| self.kept.borrow().clone())
        }

        fn put(&self, _: &Path, secret: &[u8]) -> Result<(), String> {
            self.check().map(|()| *self.kept.borrow_mut() = Some(secret.into()))
        }

        fn remove(&self, _: &Path) -> Result<(), String> {
            self.check().map(|()| *self.kept.borrow_mut() = None)
        }

        fn or_file(&self) -> bool {
            self.or_file
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("revlc \"secrets\" {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_login_goes_in_the_systems_store_and_not_in_a_file() {
        let (dir, store) = (folder("store"), Fake::new(true, true));
        system::write_to(&store, &dir, Some(b"secret")).unwrap();
        assert!(!dir.join(FILE).exists());
        assert_eq!(system::read_from(&store, &dir).unwrap().as_deref(), Some(&b"secret"[..]));
        system::write_to(&store, &dir, None).unwrap();
        assert_eq!(system::read_from(&store, &dir).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_keyring_a_file_only_the_user_can_read_has_it() {
        let (dir, store) = (folder("file"), Fake::new(false, true));
        system::write_to(&store, &dir, Some(b"secret")).unwrap();
        let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(system::read_from(&store, &dir).unwrap().as_deref(), Some(&b"secret"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_is_newer_and_moves_to_the_store_once_that_works() {
        let (dir, store) = (folder("move"), Fake::new(true, true));
        system::write_to(&store, &dir, Some(b"old")).unwrap();
        store.works.set(false);
        system::write_to(&store, &dir, Some(b"new")).unwrap();
        store.works.set(true);
        assert_eq!(system::read_from(&store, &dir).unwrap().as_deref(), Some(&b"new"[..]));
        assert!(!dir.join(FILE).exists());
        assert_eq!(store.kept.borrow().as_deref(), Some(&b"new"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_keychain_never_means_a_file() {
        let (dir, store) = (folder("never"), Fake::new(false, false));
        assert!(system::write_to(&store, &dir, Some(b"secret")).is_err());
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signing_out_removes_the_file_even_if_the_store_fails() {
        let (dir, store) = (folder("out"), Fake::new(false, true));
        system::write_to(&store, &dir, Some(b"secret")).unwrap();
        assert!(system::write_to(&store, &dir, None).is_err());
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the store this system has. Only touches the debug entry of a
    /// folder made for it.
    #[test]
    #[ignore = "uses the real Keychain or keyring"]
    fn the_real_store_keeps_replaces_and_removes() {
        let dir = folder("real");
        assert_eq!(system::read(&dir).unwrap(), None);
        // One from 1.0.0 moves in.
        std::fs::write(dir.join(FILE), br#"{"token":"from 1.0.0"}"#).unwrap();
        assert_eq!(system::read(&dir).unwrap().as_deref(), Some(&br#"{"token":"from 1.0.0"}"#[..]));
        assert!(!dir.join(FILE).exists());
        let login = serde_json::json!({ "password": "q\"uo\\te $HOME `x` 'y' pässwörd 🔑\n\u{7f}", "token": "t".repeat(2000) });
        system::write(&dir, Some(&serde_json::to_vec(&login).unwrap())).unwrap();
        assert!(!dir.join(FILE).exists());
        let kept = system::read(&dir).unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&kept).unwrap(), login);
        system::write(&dir, None).unwrap();
        assert_eq!(system::read(&dir).unwrap(), None);
        system::write(&dir, None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
