//! "Find subtitles online…": what VLC's VLSub extension does, for the video
//! that's playing. Searches OpenSubtitles by the file's hash, or by title,
//! season and episode; saves the pick next to the video, or in the app's data
//! folder if it can't go there; and loads and remembers it like any subtitle
//! file the user adds.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::container::{Source, source::is_http};
use crate::opensubtitles::{self, Api, BUILT_IN_KEY, Found, Kind, Login, Page, Problem, Refused, Search};
use crate::playlist::{Item, title_for};
use crate::playlist_file::file_uri_path;
use crate::{Player, SavedSubtitle, Session, off_main, off_shared, open_externally, secrets};

/// The languages OpenSubtitles has: its code, the name, and the other codes
/// settings and systems use for it (ISO 639).
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("ab", "Abkhazian", "abk"),
    ("af", "Afrikaans", "afr"),
    ("sq", "Albanian", "sqi alb"),
    ("am", "Amharic", "amh"),
    ("ar", "Arabic", "ara"),
    ("an", "Aragonese", "arg"),
    ("hy", "Armenian", "hye arm"),
    ("as", "Assamese", "asm"),
    ("at", "Asturian", "ast"),
    ("az-az", "Azerbaijani", "az aze"),
    ("eu", "Basque", "eus baq"),
    ("be", "Belarusian", "bel"),
    ("bn", "Bengali", "ben"),
    ("bs", "Bosnian", "bos"),
    ("br", "Breton", "bre"),
    ("bg", "Bulgarian", "bul"),
    ("my", "Burmese", "mya bur"),
    ("ca", "Catalan", "cat"),
    ("ze", "Chinese bilingual", ""),
    ("zh-ca", "Chinese (Cantonese)", "yue"),
    ("zh-cn", "Chinese (simplified)", "zh zho chi"),
    ("zh-tw", "Chinese (traditional)", "zh zho chi"),
    ("hr", "Croatian", "hrv"),
    ("cs", "Czech", "ces cze"),
    ("da", "Danish", "dan"),
    ("pr", "Dari", "prs"),
    ("nl", "Dutch", "nld dut"),
    ("en", "English", "eng"),
    ("eo", "Esperanto", "epo"),
    ("et", "Estonian", "est"),
    ("ex", "Extremaduran", "ext"),
    ("fi", "Finnish", "fin"),
    ("fr", "French", "fra fre"),
    ("gd", "Gaelic", "gla"),
    ("gl", "Galician", "glg"),
    ("ka", "Georgian", "kat geo"),
    ("de", "German", "deu ger"),
    ("el", "Greek", "ell gre"),
    ("he", "Hebrew", "heb iw"),
    ("hi", "Hindi", "hin"),
    ("hu", "Hungarian", "hun"),
    ("is", "Icelandic", "isl ice"),
    ("ig", "Igbo", "ibo"),
    ("id", "Indonesian", "ind"),
    ("ia", "Interlingua", "ina"),
    ("ga", "Irish", "gle"),
    ("it", "Italian", "ita"),
    ("ja", "Japanese", "jpn"),
    ("kn", "Kannada", "kan"),
    ("kk", "Kazakh", "kaz"),
    ("km", "Khmer", "khm"),
    ("ko", "Korean", "kor"),
    ("ku", "Kurdish", "kur"),
    ("lv", "Latvian", "lav"),
    ("lt", "Lithuanian", "lit"),
    ("lb", "Luxembourgish", "ltz"),
    ("mk", "Macedonian", "mkd mac"),
    ("ms", "Malay", "msa may"),
    ("ml", "Malayalam", "mal"),
    ("ma", "Manipuri", "mni"),
    ("mr", "Marathi", "mar"),
    ("mn", "Mongolian", "mon"),
    ("me", "Montenegrin", "cnr"),
    ("nv", "Navajo", "nav"),
    ("ne", "Nepali", "nep"),
    ("se", "Northern Sami", "sme"),
    ("no", "Norwegian", "nor nb nob nn nno"),
    ("oc", "Occitan", "oci"),
    ("or", "Odia", "ori"),
    ("fa", "Persian", "fas per"),
    ("pl", "Polish", "pol"),
    ("pt-pt", "Portuguese", "pt por"),
    ("pt-br", "Portuguese (BR)", "pt por"),
    ("pm", "Portuguese (MZ)", ""),
    ("ps", "Pushto", "pus"),
    ("ro", "Romanian", "ron rum"),
    ("ru", "Russian", "rus"),
    ("sx", "Santali", "sat"),
    ("sr", "Serbian", "srp"),
    ("sd", "Sindhi", "snd"),
    ("si", "Sinhalese", "sin"),
    ("sk", "Slovak", "slk slo"),
    ("sl", "Slovenian", "slv"),
    ("so", "Somali", "som"),
    ("az-zb", "South Azerbaijani", "azb"),
    ("es", "Spanish", "spa"),
    ("sp", "Spanish (EU)", ""),
    ("ea", "Spanish (LA)", ""),
    ("sw", "Swahili", "swa"),
    ("sv", "Swedish", "swe"),
    ("sy", "Syriac", "syr"),
    ("tl", "Tagalog", "tgl fil"),
    ("ta", "Tamil", "tam"),
    ("tt", "Tatar", "tat"),
    ("te", "Telugu", "tel"),
    ("tm-td", "Tetum", "tet"),
    ("th", "Thai", "tha"),
    ("tp", "Toki Pona", "tok"),
    ("tr", "Turkish", "tur"),
    ("tk", "Turkmen", "tuk"),
    ("uk", "Ukrainian", "ukr"),
    ("ur", "Urdu", "urd"),
    ("uz", "Uzbek", "uzb"),
    ("vi", "Vietnamese", "vie"),
    ("cy", "Welsh", "cym wel"),
];

/// OpenSubtitles' codes for languages as settings and the system write them
/// ("en, fre"; "any" and codes it doesn't have are left out). A language it
/// splits (Portuguese, Chinese) gives all its parts, unless a region says which.
fn languages_for<'a>(codes: impl IntoIterator<Item = &'a str>) -> Vec<&'static str> {
    let mut out = Vec::new();
    for code in codes {
        let code = code.trim().to_lowercase().replace('_', "-");
        let exact = LANGUAGES.iter().filter(|(c, ..)| *c == code).map(|l| l.0);
        let base = code.split('-').next().unwrap_or_default();
        let mut found: Vec<_> = exact.collect();
        if found.is_empty() {
            found = LANGUAGES.iter().filter(|(c, _, also)| *c == base || also.split(' ').any(|a| !a.is_empty() && a == base)).map(|l| l.0).collect();
        }
        for language in found {
            if !out.contains(&language) {
                out.push(language);
            }
        }
    }
    out
}

/// What to search for first, worked out from a video's path or name.
fn guess(item: &Item) -> (String, Option<u32>, Option<u32>) {
    let path = match local_path(&item.uri) {
        Some(path) => path,
        // The parser takes a file name; a stream's title may lack the extension.
        None => {
            let name = item.title.replace(['/', '\\'], " ");
            let named = crate::library::is_media(Path::new(&name));
            PathBuf::from(if named { name } else { format!("{name}.mkv") })
        }
    };
    let info = crate::meta::parse_path(&path);
    (info.show.unwrap_or(info.title), info.season, info.episode)
}

/// The path of a file on this computer (or a mounted share).
fn local_path(uri: &str) -> Option<PathBuf> {
    match uri.contains("://") {
        true => file_uri_path(uri).map(PathBuf::from),
        false => Some(PathBuf::from(uri)),
    }
}

/// Whether a video has a hash to search by: a file, or one on a web server.
fn hashable(uri: &str) -> bool {
    match local_path(uri) {
        Some(path) => path.is_file(),
        None => is_http(uri) && crate::library::is_video(Path::new(&title_for(uri))),
    }
}

fn hash_of(uri: &str) -> Option<(u64, String)> {
    if !hashable(uri) {
        return None;
    }
    if let Some(hash) = opensubtitles::playing_hash(uri) {
        return Some(hash);
    }
    let mut video = match local_path(uri) {
        Some(path) => Source::file(&path),
        None => Source::open(uri),
    }
    .ok()?;
    opensubtitles::movie_hash(&mut video)
}

// Saving

/// A stream's title made into a file name every system takes, with nothing
/// in it that could lead to another folder.
fn safe_name(title: &str) -> String {
    let title = if crate::library::is_media(Path::new(title)) { title.rsplit_once('.').map_or(title, |(stem, _)| stem) } else { title };
    let mut name = String::new();
    for c in title.chars() {
        // Room for the language and extension within the usual 255 bytes.
        if name.len() > 150 {
            break;
        }
        name.push(if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c });
    }
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == '.');
    // Names Windows keeps for devices, whatever follows the first dot.
    let device = name.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
    match name {
        "" => "Subtitles".into(),
        _ if reserved => format!("_{name}"),
        _ => name.into(),
    }
}

/// Writes `<stem>.<language>.<format>` in `dir`, or `<stem>.v2.<language>…`
/// if there's a different file by that name: never over one. Returns the
/// file, and whether it's new. libVLC reads the language right before the
/// format, and with a plain number would load it with a "<stem> 2" as well.
fn write_new(dir: &Path, stem: &OsStr, language: &str, format: &str, text: &[u8]) -> std::io::Result<(PathBuf, bool)> {
    for n in 1..100 {
        let mut name = OsString::from(stem);
        if n > 1 {
            name.push(format!(".v{n}"));
        }
        if !language.is_empty() {
            name.push(format!(".{language}"));
        }
        name.push(format!(".{format}"));
        let path = dir.join(name);
        // Only ever makes a new file; it doesn't follow a link by that name either.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                return match file.write_all(text) {
                    Ok(()) => Ok((path, true)),
                    Err(e) => {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // The same subtitles downloaded before.
                let same = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == text.len() as u64) && std::fs::read(&path).is_ok_and(|old| old == text);
                if same {
                    return Ok((path, false));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Where subtitles were saved.
struct Kept {
    path: PathBuf,
    /// Next to the video.
    beside: bool,
    /// Not there before.
    new: bool,
}

/// Saves subtitles next to a local video, or in the app's data folder for a
/// stream or a folder that can't be written to.
fn save(data_dir: &Path, item: &Item, language: &str, format: &str, text: &[u8]) -> Result<Kept, String> {
    let video = local_path(&item.uri).filter(|p| p.is_file());
    if let Some(video) = &video
        && let (Some(dir), Some(stem)) = (video.parent(), video.file_stem())
        && let Ok((path, new)) = write_new(dir, stem, language, format, text)
    {
        return Ok(Kept { path, beside: true, new });
    }
    let dir = data_dir.join("subtitles");
    let name = safe_name(&video.map_or_else(|| item.title.clone(), |v| title_for(&v.to_string_lossy())));
    std::fs::create_dir_all(&dir)
        .and_then(|()| write_new(&dir, OsStr::new(&name), language, format, text))
        .map(|(path, new)| Kept { path, beside: false, new })
        .map_err(|e| format!("Couldn't save the subtitles: {e}"))
}

// The account

/// What's kept in the data folder. Nothing secret, so showing it doesn't
/// need the stored login.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    user: Option<String>,
    /// The user entered an API key of their own.
    own_key: bool,
}

/// What's kept by [`secrets`].
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Secrets {
    key: Option<String>,
    /// Only kept in [`secrets`], never in `opensubtitles.json` or `settings.json`.
    password: Option<String>,
    token: Option<String>,
    /// When the token stops working, in Unix seconds.
    token_until: u64,
    host: Option<String>,
}

impl Secrets {
    fn is_empty(&self) -> bool {
        self.key.is_none() && self.password.is_none() && self.token.is_none() && self.host.is_none()
    }
}

/// Tokens last 24 hours; they're replaced a little before that.
const TOKEN_SECONDS: u64 = 23 * 60 * 60;

struct Account {
    dir: PathBuf,
    saved: Saved,
    /// `None` until first needed.
    secrets: Option<Secrets>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("opensubtitles.json")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The account, read when it's first used.
fn the_account(data_dir: &Path) -> &'static Mutex<Account> {
    static ACCOUNT: OnceLock<Mutex<Account>> = OnceLock::new();
    ACCOUNT.get_or_init(|| {
        let saved = crate::store::read_json(&file(data_dir)).ok().flatten().unwrap_or_default();
        Mutex::new(Account { dir: data_dir.into(), saved, secrets: None })
    })
}

fn lock(account: &Mutex<Account>) -> MutexGuard<'_, Account> {
    account.lock().unwrap_or_else(|e| e.into_inner())
}

fn account(data_dir: &Path) -> MutexGuard<'static, Account> {
    lock(the_account(data_dir))
}

impl Account {
    /// The saved login and key, asking the system for them only if there are any.
    fn secrets(&mut self) -> Result<Secrets, Problem> {
        if self.secrets.is_none() {
            let any = self.saved.user.is_some() || self.saved.own_key;
            let read = if any { secrets::read(&self.dir) } else { Ok(None) };
            let bytes = read.map_err(|e| {
                eprintln!("revlc: the OpenSubtitles login can't be read: {e}");
                Problem::new(Kind::Login, "Couldn't read your saved OpenSubtitles login")
            })?;
            self.secrets = Some(bytes.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
        }
        Ok(self.secrets.clone().unwrap_or_default())
    }

    /// Who's signed in: stays signed in as long as a password is saved to
    /// renew the token, or (for a legacy token-only login) while the token
    /// hasn't run out yet.
    fn signed_in(&mut self) -> Option<String> {
        let user = self.saved.user.clone()?;
        let secrets = self.secrets().ok()?;
        (secrets.password.is_some() || (secrets.token.is_some() && secrets.token_until > now())).then_some(user)
    }

    /// Uses the new login and key from now on, and saves them. If saving
    /// fails they still work until ReVLC quits.
    fn set(&mut self, saved: Saved, secrets: Secrets) -> Result<(), Problem> {
        let bytes = (!secrets.is_empty()).then(|| serde_json::to_vec(&secrets).unwrap_or_default());
        self.saved = saved;
        self.secrets = Some(secrets);
        secrets::write(&self.dir, bytes.as_deref()).map_err(|e| {
            eprintln!("revlc: the OpenSubtitles login can't be saved: {e}");
            Problem::new(Kind::Other, format!("That works until you quit ReVLC, but it couldn't be saved in {}", secrets::place(&self.dir)))
        })?;
        Ok(crate::store::write_json(&file(&self.dir), &self.saved, true)?)
    }

    fn api(&mut self) -> Result<Api, Problem> {
        let own = match self.saved.own_key.then(|| self.secrets()) {
            Some(Ok(secrets)) => secrets.key,
            // Entering the key again helps, signing in doesn't.
            Some(Err(e)) if BUILT_IN_KEY.is_empty() => return Err(Problem::new(Kind::Key, e.text)),
            _ => None,
        };
        match own.as_deref().unwrap_or(BUILT_IN_KEY) {
            "" => Err(Problem::new(Kind::Key, "Searching needs an OpenSubtitles API key")),
            key => Ok(Api::new(key)),
        }
    }

    fn info(&mut self) -> AccountInfo {
        AccountInfo {
            user: self.signed_in(),
            last_user: self.saved.user.clone(),
            own_key: self.saved.own_key,
            built_in: !BUILT_IN_KEY.is_empty(),
            place: secrets::place(&self.dir),
        }
    }
}

/// The login to use for a download, and whether it was just fetched from
/// `/login` (so a 401 from `/download` doesn't try logging in a second time).
enum Auth {
    Anonymous,
    Cached(Login),
    Fresh(Login),
}

impl Auth {
    fn login(&self) -> Option<&Login> {
        match self {
            Self::Anonymous => None,
            Self::Cached(login) | Self::Fresh(login) => Some(login),
        }
    }
}

/// The login for a download: `Anonymous` when not signed in. Signs in again
/// with the saved password if the cached token has run out, or if `renew` says
/// the server refused it.
fn login(account: &Mutex<Account>, api: &Api, renew: bool) -> Result<Auth, Problem> {
    let (user, secrets) = {
        let mut account = lock(account);
        let Some(user) = account.signed_in() else { return Ok(Auth::Anonymous) };
        (user, account.secrets()?)
    };
    if let (Some(token), false) = (&secrets.token, renew || secrets.token_until <= now()) {
        return Ok(Auth::Cached(Login { token: token.clone(), host: secrets.host }));
    }
    let Some(password) = secrets.password.as_deref() else {
        // Legacy token-only sign-in refused early, with no password to renew
        // it: drop the stale token while keeping any custom API key.
        let mut account = lock(account);
        if account.saved.user.as_ref() == Some(&user) {
            let current = account.secrets().unwrap_or_default();
            if current.password.is_none() {
                let saved = account.saved.clone();
                let _ = account.set(saved, Secrets { key: current.key, ..Default::default() });
            }
        }
        return Err(Problem::new(Kind::Login, "OpenSubtitles no longer accepts your sign-in. Sign in again"));
    };
    let login = match api.login(&user, password) {
        Ok(login) => login,
        Err(p) if p.kind == Kind::Login => {
            // The saved password is no longer accepted: clear credentials and
            // token so the user is prompted to sign in again, while keeping
            // any custom API key and remembering the user name for the form.
            let mut account = lock(account);
            if account.saved.user.as_ref() == Some(&user) {
                let current = account.secrets().unwrap_or_default();
                if current.password.as_deref() == Some(password) {
                    let saved = account.saved.clone();
                    let _ = account.set(saved, Secrets { key: current.key, ..Default::default() });
                }
            }
            return Err(Problem::new(Kind::Login, "OpenSubtitles no longer accepts your saved login. Sign in again"));
        }
        // Offline, 5xx, rate-limited, etc.: preserve the saved credentials so
        // the next download recovers automatically once reachable.
        Err(p) => return Err(p),
    };
    let mut account = lock(account);
    // Signed out or changed meanwhile: that stands.
    if account.saved.user.as_ref() == Some(&user) {
        let current = account.secrets().unwrap_or_default();
        if current.password.as_deref() == Some(password) {
            let secrets = Secrets {
                token: Some(login.token.clone()),
                token_until: now() + TOKEN_SECONDS,
                host: login.host.clone(),
                ..current
            };
            let saved = account.saved.clone();
            // Not being able to save the new token only means signing in again next time.
            let _ = account.set(saved, secrets);
        }
    }
    Ok(Auth::Fresh(login))
}

/// Downloads a file's text, with the account if signed in.
fn download(account: &Mutex<Account>, api: &Api, file_id: u64) -> Result<(Vec<u8>, &'static str, Option<i64>), Problem> {
    let auth = login(account, api, false)?;
    let mut granted = api.grant(file_id, auth.login());
    if granted == Err(Refused::Token) && matches!(auth, Auth::Cached(_)) {
        let renewed = login(account, api, true)?;
        granted = api.grant(file_id, renewed.login());
    }
    let grant = granted.map_err(|refused| match refused {
        Refused::Token => Problem::new(Kind::Login, "OpenSubtitles didn't accept your login. Sign in again"),
        Refused::Other(problem) => problem,
    })?;
    let (text, format) = api.fetch(&grant.link)?;
    Ok((text, format, grant.remaining))
}

fn sign_in(account: &Mutex<Account>, api: &Api, user: String, password: String) -> Result<AccountInfo, Problem> {
    let user = user.trim().to_string();
    let login = api.login(&user, &password)?;
    let mut account = lock(account);
    // Signing in again is the way out if the saved login can't be read.
    let key = account.secrets().unwrap_or_default().key;
    let saved = Saved { user: Some(user), own_key: key.is_some() };
    let secrets = Secrets {
        password: Some(password),
        token: Some(login.token),
        token_until: now() + TOKEN_SECONDS,
        host: login.host,
        key,
    };
    account.set(saved, secrets)?;
    Ok(account.info())
}

fn sign_out(account: &Mutex<Account>, api: Result<Api, Problem>) -> Result<AccountInfo, Problem> {
    let (removed, token, host) = {
        let mut account = lock(account);
        // Signing out works even if the saved login can't be read.
        let secrets = account.secrets().unwrap_or_default();
        let saved = Saved { user: None, own_key: secrets.key.is_some() };
        // First, so that a login that can't be removed isn't used again.
        let noted = crate::store::write_json(&file(&account.dir), &saved, true);
        let removed = account.set(saved, Secrets { key: secrets.key, ..Default::default() });
        let removed = noted.map_err(Problem::from).and(removed).map(|()| account.info());
        (removed, secrets.token, secrets.host)
    };
    if let (Ok(api), Some(token)) = (api, token) {
        api.logout(&Login { token, host });
    }
    removed.map_err(|_| Problem::new(Kind::Other, "You're signed out, but the saved login couldn't be removed from this computer. Try again"))
}

/// Uses an API key of the user's own, or with an empty one, none.
fn set_key(account: &mut Account, key: &str) -> Result<AccountInfo, Problem> {
    let secrets = match account.secrets() {
        Ok(secrets) => secrets,
        // The login is saved along with the key, and would be lost.
        Err(problem) if account.saved.user.is_some() => return Err(problem),
        Err(_) => Secrets::default(),
    };
    let secrets = Secrets { key: Some(key.to_string()).filter(|k| !k.is_empty()), ..secrets };
    let saved = Saved { own_key: !key.is_empty(), ..account.saved.clone() };
    account.set(saved, secrets)?;
    Ok(account.info())
}

// Commands

/// What the search window starts with. Nothing is sent to find it out.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Start {
    uri: String,
    title: String,
    season: Option<u32>,
    episode: Option<u32>,
    /// The languages to search in, most preferred first.
    languages: Vec<&'static str>,
    /// Every language there is: (code, name).
    all_languages: Vec<(&'static str, &'static str)>,
    /// Whether the video can be searched for by its hash.
    exact: bool,
    account: AccountInfo,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountInfo {
    /// Who's signed in.
    user: Option<String>,
    /// Who was last, if that has run out.
    last_user: Option<String>,
    own_key: bool,
    /// This build has an API key.
    built_in: bool,
    /// Where the login is kept.
    place: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Query {
    /// The item searched for, as in [`Start`].
    uri: String,
    /// By the file's hash first, falling back to the title.
    exact: bool,
    title: String,
    season: Option<u32>,
    episode: Option<u32>,
    languages: Vec<String>,
    page: u32,
}

#[derive(Serialize)]
pub(crate) struct Results {
    items: Vec<Found>,
    pages: u32,
    /// These are for exactly this file.
    exact: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Added {
    /// The file's name.
    name: String,
    /// Saved next to the video, not in ReVLC's folder.
    beside_video: bool,
    /// Whether the video is still the one playing, so it was loaded.
    loaded: bool,
    /// It had these subtitles before.
    already: bool,
    /// Downloads left today, if the service said.
    remaining: Option<i64>,
}

/// Runs `work` on another thread with this window's session.
async fn run<T: Send + 'static>(player: Player, work: impl FnOnce(&Session) -> Result<T, Problem> + Send + 'static) -> Result<T, Problem> {
    off_main(player, work).await?
}

fn start(core: &Session) -> Result<Start, Problem> {
    let item = core.current_item().ok_or_else(|| Problem::new(Kind::Other, "Nothing is playing"))?;
    let (title, season, episode) = guess(&item);
    let chosen = core.settings().subtitle_language.clone();
    let languages = match &chosen {
        Some(list) => languages_for(list.split(',')),
        None => Vec::new(),
    };
    let languages = if languages.is_empty() { languages_for(core.languages.iter().map(String::as_str)) } else { languages };
    Ok(Start {
        exact: hashable(&item.uri),
        uri: item.uri,
        title,
        season,
        episode,
        languages,
        all_languages: LANGUAGES.iter().map(|(code, name, _)| (*code, *name)).collect(),
        account: account(&core.data_dir).info(),
    })
}

/// Best first: for exactly this file, then in the preferred languages'
/// order, otherwise as OpenSubtitles ranks them.
fn rank(items: &mut [Found], languages: &[String]) {
    items.sort_by_key(|i| (!i.hash_match, languages.iter().position(|l| *l == i.language).unwrap_or(usize::MAX)));
}

fn search(api: &Api, query: Query) -> Result<Results, Problem> {
    let languages: Vec<String> = query.languages.into_iter().filter(|l| LANGUAGES.iter().any(|(code, ..)| code == l)).collect();
    let search = Search { languages, title: query.title.chars().take(200).collect(), season: query.season, episode: query.episode, page: query.page };
    let results = |mut page: Page, exact| {
        rank(&mut page.items, &search.languages);
        Results { items: page.items, pages: page.pages, exact }
    };
    if query.exact
        && let Some((size, hash)) = hash_of(&query.uri)
    {
        let page = api.search_hash(&search, size, &hash)?;
        if !page.items.is_empty() {
            return Ok(results(page, true));
        }
    }
    if search.title.trim().is_empty() {
        return Ok(results(Page::default(), false));
    }
    Ok(results(api.search_name(&search)?, false))
}

/// Saves and loads downloaded subtitles for `item`.
fn add(core: &Session, item: &Item, language: &str, format: &str, text: &[u8]) -> Result<Added, Problem> {
    let language = if LANGUAGES.iter().any(|(code, ..)| *code == language) { language } else { "" };
    let Kept { path, beside: beside_video, new } = save(&core.data_dir, item, language, format, text)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let done = core.add_saved_subtitle(&item.uri, &path, new).map_err(|e| format!("Saved as {name}, but it couldn't be loaded: {e}"))?;
    Ok(Added { name, beside_video, loaded: done != SavedSubtitle::Remembered, already: done == SavedSubtitle::Already, remaining: None })
}

#[tauri::command]
pub(crate) async fn subtitle_search_start(player: Player) -> Result<Start, Problem> {
    run(player, start).await
}

#[tauri::command]
pub(crate) async fn subtitle_search(player: Player, query: Query) -> Result<Results, Problem> {
    run(player, |core| {
        let api = account(&core.data_dir).api()?;
        search(&api, query)
    })
    .await
}

#[tauri::command]
pub(crate) async fn subtitle_download(player: Player, uri: String, file_id: u64, language: String) -> Result<Added, Problem> {
    run(player, move |core| {
        // The item searched for, even if another has started since.
        let item = core.playlist().items.iter().find(|i| i.uri == uri).cloned();
        let item = item.unwrap_or_else(|| Item { title: title_for(&uri), uri, options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None });
        let api = account(&core.data_dir).api()?;
        let (text, format, remaining) = download(the_account(&core.data_dir), &api, file_id)?;
        Ok(Added { remaining, ..add(core, &item, &language, format, &text)? })
    })
    .await
}

#[tauri::command]
pub(crate) async fn subtitle_account(player: Player) -> Result<AccountInfo, Problem> {
    off_shared(player, |core| account(&core.data_dir).info()).await.map_err(Problem::from)
}

#[tauri::command]
pub(crate) async fn subtitle_sign_in(player: Player, user: String, password: String) -> Result<AccountInfo, Problem> {
    off_shared(player, move |core| {
        let acc = the_account(&core.data_dir);
        let api = lock(acc).api()?;
        sign_in(acc, &api, user, password)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn subtitle_sign_out(player: Player) -> Result<AccountInfo, Problem> {
    off_shared(player, |core| {
        let acc = the_account(&core.data_dir);
        let api = lock(acc).api();
        sign_out(acc, api)
    })
    .await?
}

/// Opens the page for getting an API key, or an account, or the site itself
/// (the credit), in the browser.
#[tauri::command]
pub(crate) fn subtitle_site(page: String) {
    open_externally(match page.as_str() {
        "key" => "https://www.opensubtitles.com/en/consumers",
        "home" => "https://opensubtitles.com",
        _ => "https://www.opensubtitles.com/en",
    });
}

/// Saves the user's own API key; an empty one removes it.
#[tauri::command]
pub(crate) async fn subtitle_set_key(player: Player, key: String) -> Result<AccountInfo, Problem> {
    off_shared(player, move |core| {
        let key = key.trim().to_string();
        if !key.bytes().all(|b| b.is_ascii_graphic()) || key.len() > 200 {
            return Err(Problem::new(Kind::Key, "That doesn't look like an API key"));
        }
        set_key(&mut account(&core.data_dir), &key)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beside::autodetects;
    use crate::opensubtitles::tests::{Stub, answer};
    use crate::playlist_file::file_uri;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("revlc-subs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn item(uri: &str, title: &str) -> Item {
        Item { uri: uri.into(), title: title.into(), options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None }
    }

    #[test]
    fn languages_from_settings_and_the_system() {
        assert_eq!(languages_for(["en", " fre", "GER", "any", "xx", "", "eng"]), ["en", "fr", "de"]);
        // OpenSubtitles splits some languages; a region picks one.
        assert_eq!(languages_for(["pt"]), ["pt-pt", "pt-br"]);
        assert_eq!(languages_for(["pt_BR", "zh-TW"]), ["pt-br", "zh-tw"]);
        assert_eq!(languages_for(["nb", "en-GB"]), ["no", "en"]);
    }

    #[test]
    fn what_to_search_for_comes_from_the_name() {
        assert_eq!(guess(&item("/tv/Dark (2017)/Season 1/S01E02.mkv", "")), ("Dark".into(), Some(1), Some(2)));
        assert_eq!(guess(&item("/films/Sintel.2010.1080p.BluRay.mkv", "")), ("Sintel".into(), None, None));
        assert_eq!(guess(&item("https://example.org/v?id=3", "Some.Show.S02E05.720p.WEB-DL")), ("Some Show".into(), Some(2), Some(5)));
        assert_eq!(guess(&item("https://example.org/a.mp4", "Either/Or.mp4")).0, "Either Or");
    }

    #[test]
    fn names_from_a_stream_stay_in_their_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("a\\b:c*?.mp4"), "a_b_c__");
        assert_eq!(safe_name(" .. "), "Subtitles");
        assert_eq!(safe_name("con.mkv"), "_con");
        assert_eq!(safe_name("COM1.part"), "_COM1.part");
        assert!(safe_name(&"é".repeat(400)).len() <= 152);
    }

    #[test]
    fn saves_next_to_the_video_and_never_over_a_file() {
        let dir = dir("beside");
        let video = dir.join("My Film.mkv");
        std::fs::write(&video, b"x").unwrap();
        let item = item(video.to_str().unwrap(), "My Film.mkv");
        let data = dir.join("data");
        let name = |text: &[u8]| {
            let Kept { path, beside, .. } = save(&data, &item, "en", "srt", text).unwrap();
            assert!(beside);
            path.file_name().unwrap().to_string_lossy().into_owned()
        };
        std::fs::write(dir.join("My Film.en.srt"), b"mine").unwrap();
        assert_eq!(name(b"one"), "My Film.v2.en.srt");
        assert_eq!(name(b"two"), "My Film.v3.en.srt");
        // The same subtitles again are the same file.
        assert_eq!(name(b"one"), "My Film.v2.en.srt");
        // libVLC finds it with this film, not with the next.
        let loads_with = |film: &str| autodetects(&dir.join(film), &dir.join("My Film.v2.en.srt"), 3);
        assert!(loads_with("My Film.mkv") && !loads_with("My Film 2.mkv"));
        assert_eq!(std::fs::read(dir.join("My Film.en.srt")).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_subtitles_are_loaded_once() {
        let (core, mock, _, dir) = crate::tests::test_core("subtitles-once");
        let film = dir.join("Film.mkv");
        std::fs::write(&film, b"x").unwrap();
        std::fs::write(dir.join("Film.fr.srt"), b"un").unwrap();
        core.add(vec![film.to_string_lossy().into_owned()], true).unwrap();
        let item = item(&core.current_uri().unwrap(), "Film.mkv");
        let already = |language, text| add(&core, &item, language, "srt", text).unwrap().already;
        assert!(!already("en", b"one"));
        assert!(already("en", b"one"));
        assert!(!already("en", b"two"));
        // There when the film opened, so libVLC has it.
        mock.subtitle_files.lock().unwrap().push(file_uri(&dir.join("Film.fr.srt").to_string_lossy()));
        assert!(already("fr", b"un"));
        // There now, but not when it opened: from another window, say.
        std::fs::write(dir.join("Film.de.srt"), b"eins").unwrap();
        assert!(!already("de", b"eins"));
        // Deleted and downloaded again, it isn't the file libVLC loaded.
        std::fs::remove_file(dir.join("Film.en.srt")).unwrap();
        assert!(!already("en", b"one"));
        assert_eq!(mock.added_subtitles.lock().unwrap().len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saves_in_the_data_folder_for_a_stream() {
        let dir = dir("stream");
        let Kept { path, beside, .. } = save(&dir, &item("https://example.org/x", "../Live: one.mp4"), "", "srt", b"one").unwrap();
        assert!(!beside);
        assert_eq!(path, dir.join("subtitles").join("_Live_ one.srt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn saves_in_the_data_folder_if_the_videos_cant_be_written() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir("read-only");
        let films = dir.join("films");
        std::fs::create_dir(&films).unwrap();
        std::fs::write(films.join("Film.mkv"), b"x").unwrap();
        std::fs::set_permissions(&films, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root can write anywhere; nothing to see then.
        if std::fs::write(films.join("probe"), b"").is_err() {
            let Kept { path, beside, .. } = save(&dir, &item(films.join("Film.mkv").to_str().unwrap(), "Film.mkv"), "en", "srt", b"one").unwrap();
            assert_eq!((path, beside), (dir.join("subtitles").join("Film.en.srt"), false));
        }
        std::fs::set_permissions(&films, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn searches_by_hash_then_by_name() {
        let dir = dir("search");
        let video = dir.join("Sintel.mkv");
        std::fs::write(&video, vec![0u8; 100_000]).unwrap();
        let list = |id: u64, language: &str, hash: bool| {
            format!(r#"{{"attributes":{{"language":"{language}","release":"r","moviehash_match":{hash},"files":[{{"file_id":{id}}}]}}}}"#)
        };
        let page = |items: &[String]| answer(200, &format!(r#"{{"total_pages":1,"data":[{}]}}"#, items.join(",")));
        let query = |uri: &Path| Query {
            uri: uri.to_string_lossy().into_owned(),
            exact: true,
            title: "Sintel".into(),
            season: None,
            episode: None,
            languages: vec!["fr".into(), "en".into(), "../x".into()],
            page: 1,
        };
        let stub = Stub::start(vec![page(&[list(1, "en", true)]), page(&[]), page(&[list(2, "en", false), list(3, "fr", false), list(4, "en", true)])]);
        let api = Api::at(&stub.base);

        let found = search(&api, query(&video)).unwrap();
        assert!(found.exact && found.items[0].file_id == 1);
        // Nothing for the hash: by name, best first.
        let found = search(&api, query(&video)).unwrap();
        assert!(!found.exact);
        assert_eq!(found.items.iter().map(|i| i.file_id).collect::<Vec<_>>(), [4, 3, 2]);

        let asked: Vec<_> = stub.requests().iter().map(|r| r.lines().next().unwrap().to_string()).collect();
        let by_hash = "GET /subtitles?languages=en,fr&moviebytesize=100000&moviehash=00000000000186a0 HTTP/1.1";
        assert_eq!(asked, [by_hash, by_hash, "GET /subtitles?languages=en,fr&query=sintel HTTP/1.1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn reload_account(dir: &Path) -> Mutex<Account> {
        let saved = crate::store::read_json(&file(dir)).ok().flatten().unwrap_or_default();
        Mutex::new(Account { dir: dir.into(), saved, secrets: None })
    }

    #[test]
    fn a_login_that_ran_out_is_renewed_once() {
        let dir = dir("login");
        let secrets = Secrets { password: Some("pw".into()), token: Some("old".into()), token_until: now() + 1000, ..Default::default() };
        let account = Mutex::new(Account { dir: dir.clone(), saved: Saved { user: Some("me".into()), own_key: false }, secrets: Some(secrets) });
        let stub = Stub::start(vec![
            answer(401, r#"{"message":"invalid token"}"#),
            answer(200, r#"{"token":"new","base_url":"evil.example","status":200}"#),
            answer(200, r#"{"link":"BASE/file/1","remaining":19}"#),
            answer(200, "1\n00:00:01,000 --> 00:00:02,000\nHello\n"),
        ]);
        let (text, format, remaining) = download(&account, &Api::at(&stub.base), 7).unwrap();
        assert!(text.ends_with(b"Hello\n"));
        assert_eq!((format, remaining), ("srt", Some(19)));

        let requests = stub.requests();
        assert!(requests[0].contains("Bearer old") && requests[0].contains(r#""file_id":7"#), "{}", requests[0]);
        assert!(requests[1].starts_with("POST /login") && requests[1].contains(r#""password":"pw""#));
        assert!(requests[2].contains("Bearer new"));
        // The file itself is asked for without the key or the login.
        assert!(!requests[3].contains("Bearer") && !requests[3].contains("test-key"));
        // opensubtitles.json has nothing secret in it.
        let kept = std::fs::read_to_string(file(&dir)).unwrap();
        assert!(kept.contains("me") && !kept.contains("pw") && !kept.contains("new"));
        // Refreshed token persisted to secrets.
        let reloaded = reload_account(&dir);
        let reloaded_secrets = lock(&reloaded).secrets().unwrap();
        assert_eq!(reloaded_secrets.password.as_deref(), Some("pw"));
        assert_eq!(reloaded_secrets.token.as_deref(), Some("new"));
        let _ = secrets::write(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expired_token_persists_across_days_and_reauthenticates_transparently() {
        let dir = dir("expired-token");
        let stub = Stub::start(vec![
            answer(200, r#"{"token":"day1","base_url":"vip-api.opensubtitles.com"}"#),
            answer(200, r#"{"token":"day5","base_url":"api.opensubtitles.com"}"#),
            answer(200, r#"{"link":"BASE/file/2","remaining":99}"#),
            answer(200, "1\n00:00:01,000 --> 00:00:02,000\nDay 5\n"),
        ]);
        let api = Api::at(&stub.base);

        // Initial sign-in saves credentials into secrets, never opensubtitles.json.
        let account = reload_account(&dir);
        let info = sign_in(&account, &api, " alice ".into(), "hunter2".into()).unwrap();
        assert_eq!(info.user.as_deref(), Some("alice"));
        let kept_json = std::fs::read_to_string(file(&dir)).unwrap();
        assert!(kept_json.contains("alice") && !kept_json.contains("hunter2") && !kept_json.contains("day1"));

        // Simulate 5 days later: expire the cached token and reload from disk/secrets.
        {
            let mut acc = lock(&account);
            let mut s = acc.secrets().unwrap();
            s.token_until = now().saturating_sub(4 * 86_400);
            let saved = acc.saved.clone();
            acc.set(saved, s).unwrap();
        }
        let after_restart = reload_account(&dir);
        assert_eq!(lock(&after_restart).signed_in().as_deref(), Some("alice"));

        // Download refreshes the expired token directly without failing.
        let (text, format, remaining) = download(&after_restart, &api, 42).unwrap();
        assert!(text.ends_with(b"Day 5\n"));
        assert_eq!((format, remaining), ("srt", Some(99)));

        let requests = stub.requests();
        assert_eq!(requests.len(), 4);
        assert!(requests[1].starts_with("POST /login") && requests[1].contains(r#""username":"alice""#));
        assert!(requests[2].contains("Bearer day5"));

        // Updated token and host are saved for subsequent downloads.
        let refreshed = lock(&reload_account(&dir)).secrets().unwrap();
        assert_eq!(refreshed.token.as_deref(), Some("day5"));
        assert_eq!(refreshed.host.as_deref(), Some("api.opensubtitles.com"));
        assert_eq!(refreshed.password.as_deref(), Some("hunter2"));
        assert!(refreshed.token_until > now());

        let _ = secrets::write(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_401_does_not_loop_relogin() {
        let dir = dir("no-loop");
        let stub = Stub::start(vec![
            answer(401, r#"{"message":"expired"}"#),
            answer(200, r#"{"token":"fresh"}"#),
            answer(401, r#"{"message":"still rejected"}"#),
        ]);
        let secrets = Secrets { password: Some("pw".into()), token: Some("old".into()), token_until: now() + 1000, ..Default::default() };
        let account = Mutex::new(Account { dir: dir.clone(), saved: Saved { user: Some("me".into()), own_key: false }, secrets: Some(secrets) });
        let err = download(&account, &Api::at(&stub.base), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Login);
        // Exactly one /download (old), one /login, one /download (fresh).
        let requests = stub.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].starts_with("POST /download"));
        assert!(requests[1].starts_with("POST /login"));
        assert!(requests[2].starts_with("POST /download"));

        // When token is already locally expired, a fresh token that gets 401 does not call /login a second time.
        let stub2 = Stub::start(vec![
            answer(200, r#"{"token":"fresh2"}"#),
            answer(401, r#"{"message":"rejected"}"#),
        ]);
        let secrets2 = Secrets { password: Some("pw".into()), token: Some("old".into()), token_until: 0, ..Default::default() };
        let account2 = Mutex::new(Account { dir: dir.clone(), saved: Saved { user: Some("me".into()), own_key: false }, secrets: Some(secrets2) });
        let err = download(&account2, &Api::at(&stub2.base), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Login);
        let requests2 = stub2.requests();
        assert_eq!(requests2.len(), 2);
        assert!(requests2[0].starts_with("POST /login"));
        assert!(requests2[1].starts_with("POST /download"));

        let _ = secrets::write(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_password_on_relogin_clears_credentials_and_prompts_login() {
        let dir = dir("wrong-pw");
        let stub = Stub::start(vec![
            answer(401, r#"{"message":"expired"}"#),
            answer(401, r#"{"message":"invalid credentials"}"#),
        ]);
        let initial = Secrets {
            key: None,
            password: Some("old-pw".into()),
            token: Some("old-token".into()),
            token_until: now() + 1000,
            host: Some("vip-api.opensubtitles.com".into()),
        };
        let account = Mutex::new(Account { dir: dir.clone(), saved: Saved::default(), secrets: None });
        lock(&account).set(Saved { user: Some("alice".into()), own_key: false }, initial).unwrap();

        let err = download(&account, &Api::at(&stub.base), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Login);
        assert!(!err.text.contains("old-pw") && !err.text.contains("old-token"));

        // Stale credentials & token are cleared from the secret store, while last_user stays for pre-fill.
        assert_eq!(secrets::read(&dir).unwrap(), None);
        let reloaded = reload_account(&dir);
        let info = lock(&reloaded).info();
        assert_eq!(info.user, None);
        assert_eq!(info.last_user.as_deref(), Some("alice"));

        // With a custom API key set, wrong password clears login credentials while preserving the API key.
        let dir_key = dir.join("with-key");
        std::fs::create_dir_all(&dir_key).unwrap();
        let stub_key = Stub::start(vec![answer(401, r#"{"message":"invalid credentials"}"#)]);
        let with_key = Mutex::new(Account { dir: dir_key.clone(), saved: Saved::default(), secrets: None });
        lock(&with_key)
            .set(
                Saved { user: Some("alice".into()), own_key: true },
                Secrets { key: Some("my-api-key".into()), password: Some("bad-pw".into()), token: Some("old".into()), token_until: 0, host: None },
            )
            .unwrap();
        let err = download(&with_key, &Api::at(&stub_key.base), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Login);
        let kept = lock(&reload_account(&dir_key)).secrets().unwrap();
        assert_eq!(kept.key.as_deref(), Some("my-api-key"));
        assert_eq!((kept.password, kept.token, kept.host), (None, None, None));

        let _ = secrets::write(&dir, None);
        let _ = secrets::write(&dir_key, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transient_error_on_relogin_preserves_credentials_and_recovers() {
        let dir = dir("transient-err");
        let initial = Secrets {
            password: Some("pw".into()),
            token: Some("expired".into()),
            token_until: 0,
            host: None,
            key: None,
        };
        let account = Mutex::new(Account { dir: dir.clone(), saved: Saved::default(), secrets: None });
        lock(&account).set(Saved { user: Some("alice".into()), own_key: false }, initial).unwrap();

        // 1. Offline / unreachable error must NOT wipe credentials.
        let err = download(&account, &Api::at("http://127.0.0.1:9"), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Offline);
        assert_eq!(lock(&reload_account(&dir)).signed_in().as_deref(), Some("alice"));
        assert_eq!(lock(&reload_account(&dir)).secrets().unwrap().password.as_deref(), Some("pw"));

        // 2. Server 503 error must NOT wipe credentials either.
        let stub_503 = Stub::start(vec![answer(503, "<html>unavailable</html>")]);
        let err = download(&account, &Api::at(&stub_503.base), 7).unwrap_err();
        assert_eq!(err.kind, Kind::Other);
        assert_eq!(lock(&reload_account(&dir)).signed_in().as_deref(), Some("alice"));
        assert_eq!(lock(&reload_account(&dir)).secrets().unwrap().password.as_deref(), Some("pw"));

        // 3. Once back online, download automatically re-authenticates and succeeds.
        let stub_ok = Stub::start(vec![
            answer(200, r#"{"token":"recovered"}"#),
            answer(200, r#"{"link":"BASE/file/9","remaining":15}"#),
            answer(200, "1\n00:00:01,000 --> 00:00:02,000\nBack online\n"),
        ]);
        let (text, format, remaining) = download(&account, &Api::at(&stub_ok.base), 9).unwrap();
        assert!(text.ends_with(b"Back online\n"));
        assert_eq!((format, remaining), ("srt", Some(15)));

        let _ = secrets::write(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_out_removes_all_login_secrets_and_logs_out_on_server() {
        let dir = dir("sign-out");
        let stub = Stub::start(vec![
            answer(200, r#"{"token":"tok1","base_url":"api.opensubtitles.com"}"#),
            answer(200, r#"{"status":200}"#),
        ]);
        let api = Api::at(&stub.base);

        let account = reload_account(&dir);
        sign_in(&account, &api, "alice".into(), "pw".into()).unwrap();
        assert!(secrets::read(&dir).unwrap().is_some());

        let info = sign_out(&account, Ok(Api::at(&stub.base))).unwrap();
        assert_eq!((info.user, info.last_user), (None, None));
        assert_eq!(secrets::read(&dir).unwrap(), None);
        assert_eq!(lock(&reload_account(&dir)).signed_in(), None);

        let requests = stub.requests();
        assert!(requests[1].starts_with("DELETE /logout") && requests[1].contains("Bearer tok1"));

        // With a custom API key, sign-out clears password/token/host while preserving the key.
        let dir_key = dir.join("with-key");
        std::fs::create_dir_all(&dir_key).unwrap();
        let with_key = Mutex::new(Account { dir: dir_key.clone(), saved: Saved::default(), secrets: None });
        lock(&with_key)
            .set(
                Saved { user: Some("alice".into()), own_key: true },
                Secrets { key: Some("user-key".into()), password: Some("pw".into()), token: Some("tok2".into()), token_until: now() + 1000, host: Some("vip.opensubtitles.com".into()) },
            )
            .unwrap();
        let info = sign_out(&with_key, Err(Problem::new(Kind::Offline, "offline"))).unwrap();
        assert_eq!((info.user, info.last_user, info.own_key), (None, None, true));
        let kept = lock(&reload_account(&dir_key)).secrets().unwrap();
        assert_eq!(kept.key.as_deref(), Some("user-key"));
        assert_eq!((kept.password, kept.token, kept.token_until, kept.host), (None, None, 0, None));

        let _ = secrets::write(&dir, None);
        let _ = secrets::write(&dir_key, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_store_that_fails_neither_signs_back_in_nor_loses_the_login() {
        let dir = dir("store-fails");
        let stub = Stub::start(vec![answer(200, r#"{"token":"tok1","base_url":"api.opensubtitles.com"}"#), answer(200, r#"{"status":200}"#)]);
        let account = reload_account(&dir);
        sign_in(&account, &Api::at(&stub.base), "alice".into(), "pw".into()).unwrap();

        // Not read since ReVLC started: a new key would be all that's saved.
        secrets::fail(&dir, true);
        let again = reload_account(&dir);
        assert!(set_key(&mut lock(&again), "user-key").is_err());
        secrets::fail(&dir, false);
        assert_eq!(set_key(&mut lock(&again), "user-key").unwrap().user.as_deref(), Some("alice"));
        assert_eq!(lock(&reload_account(&dir)).secrets().unwrap().password.as_deref(), Some("pw"));

        secrets::fail(&dir, true);
        assert!(sign_out(&account, Ok(Api::at(&stub.base))).unwrap_err().text.starts_with("You're signed out"));
        assert!(stub.requests()[1].starts_with("DELETE /logout"));
        secrets::fail(&dir, false);
        assert_eq!(lock(&reload_account(&dir)).signed_in(), None);
        // Trying again removes it.
        sign_out(&account, Err(Problem::new(Kind::Offline, "offline"))).unwrap();
        assert_eq!(secrets::read(&dir).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_token_only_state_stays_compatible_and_upgrades_on_sign_in() {
        let dir = dir("legacy");

        // 1. Legacy token-only state still within 24h: stays signed in and downloads.
        let account = Mutex::new(Account { dir: dir.clone(), saved: Saved::default(), secrets: None });
        lock(&account)
            .set(
                Saved { user: Some("legacy-user".into()), own_key: false },
                Secrets { password: None, token: Some("legacy-tok".into()), token_until: now() + 3600, host: None, key: None },
            )
            .unwrap();
        let reloaded = reload_account(&dir);
        assert_eq!(lock(&reloaded).signed_in().as_deref(), Some("legacy-user"));
        let stub_ok = Stub::start(vec![
            answer(200, r#"{"link":"BASE/file/3","remaining":10}"#),
            answer(200, "1\n00:00:01,000 --> 00:00:02,000\nLegacy ok\n"),
        ]);
        let (text, _, remaining) = download(&reloaded, &Api::at(&stub_ok.base), 3).unwrap();
        assert!(text.ends_with(b"Legacy ok\n") && remaining == Some(10));

        // 2. Legacy token rejected early (401): clears stale token, returns Kind::Login, preserves last_user.
        let stub_401 = Stub::start(vec![answer(401, r#"{"message":"expired"}"#)]);
        let err = download(&reloaded, &Api::at(&stub_401.base), 3).unwrap_err();
        assert_eq!(err.kind, Kind::Login);
        assert_eq!(secrets::read(&dir).unwrap(), None);
        let info = lock(&reload_account(&dir)).info();
        assert_eq!(info.user, None);
        assert_eq!(info.last_user.as_deref(), Some("legacy-user"));

        // 3. Expired legacy token on disk (without password): reports signed out with last_user pre-filled.
        lock(&account)
            .set(
                Saved { user: Some("legacy-user".into()), own_key: false },
                Secrets { password: None, token: Some("expired-legacy".into()), token_until: now().saturating_sub(60), host: None, key: None },
            )
            .unwrap();
        let expired_reload = reload_account(&dir);
        let info = lock(&expired_reload).info();
        assert_eq!(info.user, None);
        assert_eq!(info.last_user.as_deref(), Some("legacy-user"));

        // 4. Signing in once upgrades cleanly to persistent password-backed credentials.
        let stub_upgrade = Stub::start(vec![answer(200, r#"{"token":"upgraded-tok"}"#)]);
        let upgraded = sign_in(&expired_reload, &Api::at(&stub_upgrade.base), "legacy-user".into(), "new-pw".into()).unwrap();
        assert_eq!(upgraded.user.as_deref(), Some("legacy-user"));
        let saved_secrets = lock(&reload_account(&dir)).secrets().unwrap();
        assert_eq!(saved_secrets.password.as_deref(), Some("new-pw"));
        assert_eq!(saved_secrets.token.as_deref(), Some("upgraded-tok"));

        let _ = secrets::write(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
