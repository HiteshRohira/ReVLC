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
    /// Only where [`secrets::KEEPS_PASSWORD`].
    password: Option<String>,
    token: Option<String>,
    /// When the token stops working, in Unix seconds.
    token_until: u64,
    host: Option<String>,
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
                Problem::new(Kind::Login, format!("Couldn't read your OpenSubtitles login from {}", secrets::PLACE))
            })?;
            self.secrets = Some(bytes.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
        }
        Ok(self.secrets.clone().unwrap_or_default())
    }

    /// Who's signed in: nobody once the token has run out, unless there's a
    /// password to get another with. Downloads then go on without an account.
    fn signed_in(&mut self) -> Option<String> {
        let user = self.saved.user.clone()?;
        if secrets::KEEPS_PASSWORD {
            return Some(user);
        }
        let secrets = self.secrets().ok()?;
        (secrets.password.is_some() || (secrets.token.is_some() && secrets.token_until > now())).then_some(user)
    }

    /// Uses the new login and key from now on, and saves them. If saving
    /// fails they still work until ReVLC quits.
    fn set(&mut self, saved: Saved, secrets: Secrets) -> Result<(), Problem> {
        let any = saved.user.is_some() || saved.own_key;
        let bytes = serde_json::to_vec(&secrets).unwrap_or_default();
        self.saved = saved;
        self.secrets = Some(secrets);
        secrets::write(&self.dir, any.then_some(&bytes[..])).map_err(|e| {
            eprintln!("revlc: the OpenSubtitles login can't be saved: {e}");
            Problem::new(Kind::Other, format!("That works until you quit ReVLC, but it couldn't be saved in {}", secrets::PLACE))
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
            place: secrets::PLACE,
            keeps_password: secrets::KEEPS_PASSWORD,
        }
    }
}

/// The login for a download: `None` when not signed in. Signs in again if the
/// saved token has run out, or if `renew` says the server refused it.
fn login(account: &Mutex<Account>, api: &Api, renew: bool) -> Result<Option<Login>, Problem> {
    let (user, secrets) = {
        let mut account = lock(account);
        let Some(user) = account.signed_in() else { return Ok(None) };
        (user, account.secrets()?)
    };
    if let (Some(token), false) = (&secrets.token, renew || secrets.token_until <= now()) {
        return Ok(Some(Login { token: token.clone(), host: secrets.host }));
    }
    let Some(password) = secrets.password.as_deref() else {
        // Refused early, with no password to get another: signed out.
        let mut account = lock(account);
        let saved = account.saved.clone();
        let _ = account.set(saved, Secrets { token: None, ..secrets });
        return Err(Problem::new(Kind::Login, "OpenSubtitles no longer accepts your sign-in. Sign in again"));
    };
    let login = api.login(&user, password).map_err(|p| match p.kind {
        Kind::Login => Problem::new(Kind::Login, "OpenSubtitles no longer accepts your saved login. Sign in again"),
        _ => p,
    })?;
    let mut account = lock(account);
    // Signed out or changed meanwhile: that stands.
    if account.saved.user.as_ref() == Some(&user) {
        let secrets = Secrets { token: Some(login.token.clone()), token_until: now() + TOKEN_SECONDS, host: login.host.clone(), ..account.secrets()? };
        let saved = account.saved.clone();
        // Not being able to save the new token only means signing in again next time.
        let _ = account.set(saved, secrets);
    }
    Ok(Some(login))
}

/// Downloads a file's text, with the account if signed in.
fn download(account: &Mutex<Account>, api: &Api, file_id: u64) -> Result<(Vec<u8>, &'static str, Option<i64>), Problem> {
    let mut as_user = login(account, api, false)?;
    let mut granted = api.grant(file_id, as_user.as_ref());
    if granted == Err(Refused::Token) {
        as_user = login(account, api, true)?;
        granted = api.grant(file_id, as_user.as_ref());
    }
    let grant = granted.map_err(|refused| match refused {
        Refused::Token => Problem::new(Kind::Login, "OpenSubtitles didn't accept your login. Sign in again"),
        Refused::Other(problem) => problem,
    })?;
    let (text, format) = api.fetch(&grant.link)?;
    Ok((text, format, grant.remaining))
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

#[derive(Serialize)]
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
    /// The password is kept too, so signing in lasts.
    keeps_password: bool,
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
        let user = user.trim().to_string();
        let api = account(&core.data_dir).api()?;
        let login = api.login(&user, &password)?;
        let mut account = account(&core.data_dir);
        // Signing in again is the way out if the saved login can't be read.
        let key = account.secrets().unwrap_or_default().key;
        let saved = Saved { user: Some(user), own_key: key.is_some() };
        let secrets = Secrets {
            password: secrets::KEEPS_PASSWORD.then_some(password),
            token: Some(login.token),
            token_until: now() + TOKEN_SECONDS,
            host: login.host,
            key,
        };
        account.set(saved, secrets)?;
        Ok(account.info())
    })
    .await?
}

#[tauri::command]
pub(crate) async fn subtitle_sign_out(player: Player) -> Result<AccountInfo, Problem> {
    off_shared(player, |core| {
        let mut account = account(&core.data_dir);
        // Signing out works even if the saved login can't be read.
        let secrets = account.secrets().unwrap_or_default();
        let api = account.api();
        let saved = Saved { user: None, own_key: secrets.key.is_some() };
        account.set(saved, Secrets { key: secrets.key, ..Default::default() })?;
        let info = account.info();
        drop(account);
        if let (Ok(api), Some(token)) = (api, secrets.token) {
            api.logout(&Login { token, host: secrets.host });
        }
        Ok(info)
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
        let mut account = account(&core.data_dir);
        let secrets = Secrets { key: Some(key.clone()).filter(|k| !k.is_empty()), ..account.secrets().unwrap_or_default() };
        let saved = Saved { own_key: !key.is_empty(), ..account.saved.clone() };
        account.set(saved, secrets)?;
        Ok(account.info())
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
        // With only the token kept, being signed in ends when it does.
        let token = |until| Some(Secrets { token: Some("t".into()), token_until: until, ..Default::default() });
        let signed_in = |secrets| {
            Account { dir: dir.clone(), saved: Saved { user: Some("me".into()), own_key: false }, secrets }.signed_in().is_some()
        };
        assert!(signed_in(token(now() + 60)));
        assert_eq!(signed_in(token(now())), secrets::KEEPS_PASSWORD);
        // opensubtitles.json has nothing secret in it.
        let kept = std::fs::read_to_string(file(&dir)).unwrap();
        assert!(kept.contains("me") && !kept.contains("pw") && !kept.contains("new"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
