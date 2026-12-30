//! The official add-ons: those built into the app (`addons/catalog.json` and
//! the `.lua` files `build.rs` embeds), and those the project's site offers
//! (see `site.rs`). Of each, the newer one counts.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manager::Listing;
use super::revlc;

include!(concat!(env!("OUT_DIR"), "/bundled_addons.rs"));

const CATALOG_JSON: &str = include_str!("../../../addons/catalog.json");

/// The most entries read from the site's catalogue, and what one may hold.
const MAX_ENTRIES: usize = 100;
const MAX_USES: usize = 8;

/// One thing an official add-on does with the user's things, for the question
/// asked before it's installed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Use {
    pub icon: String,
    pub text: String,
}

/// One add-on in a catalogue.
#[derive(Clone, Debug, Deserialize)]
pub struct CatalogSpec {
    pub id: String,
    pub file: String,
    pub title: String,
    pub version: String,
    pub author: String,
    pub category: String,
    pub icon: String,
    pub description: String,
    pub uses: Vec<Use>,
    /// The SHA-256 of its file, which everything here is about.
    #[serde(default)]
    pub sha256: String,
    /// The `revlc.version` it needs.
    #[serde(default)]
    pub revlc: u32,
    /// Whether it's the one built into the app.
    #[serde(skip)]
    pub built_in: bool,
}

impl CatalogSpec {
    /// Whether this version of ReVLC can run it.
    pub fn fits(&self) -> bool {
        i64::from(self.revlc) <= i64::from(revlc::VERSION)
    }

    /// What to say of a file that is this one.
    pub fn about(&self) -> Official {
        Official {
            hash: self.sha256.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            uses: self.uses.clone(),
            built_in: self.built_in,
        }
    }
}

/// What the catalogue a file came from says about it. It holds for the file
/// with this hash only: anyone can name theirs the same.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Official {
    pub hash: String,
    pub author: String,
    pub description: String,
    pub uses: Vec<Use>,
    /// It's built into the app, rather than from the site.
    pub built_in: bool,
}

/// Live catalog entry sent to the UI, enriched with install/active state.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub id: String,
    pub file: String,
    pub title: String,
    pub version: String,
    pub author: String,
    pub category: String,
    pub icon: String,
    pub description: String,
    pub installed: bool,
    pub active: bool,
    pub allowed: bool,
    /// False if it needs a newer ReVLC.
    pub available: bool,
    pub update_available: bool,
    pub installed_version: Option<String>,
    /// The hash of the installed file.
    pub hash: Option<String>,
    pub uses: Vec<Use>,
    /// The hash of the file that getting or updating it installs, which
    /// `author` and `uses` are about.
    pub offered_hash: String,
    pub built_in: bool,
}

/// The add-ons built into the app.
pub fn built_in() -> &'static [CatalogSpec] {
    static SPECS: OnceLock<Vec<CatalogSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut specs: Vec<CatalogSpec> = serde_json::from_str(CATALOG_JSON).expect("addons/catalog.json must be valid JSON");
        for spec in &mut specs {
            spec.built_in = true;
            spec.sha256 = sha256_hex(bundled_source(&spec.file).expect("addons/catalog.json names a file that isn't there").as_bytes());
        }
        specs
    })
}

pub fn bundled_source(file: &str) -> Option<&'static str> {
    BUNDLED_ADDONS.iter().find(|(name, _)| *name == file).map(|(_, src)| *src)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The add-ons on offer: those built in, or the site's newer version if this
/// ReVLC can run it, then the others the site has.
pub fn offers<'a>(site: &'a [CatalogSpec]) -> Vec<&'a CatalogSpec> {
    let ours: &'a [CatalogSpec] = built_in();
    let newer = |spec: &&'a CatalogSpec, than: &CatalogSpec| spec.id == than.id && spec.fits() && version_is_newer(&spec.version, Some(&than.version));
    let first = ours.iter().map(|own| site.iter().find(|s| newer(s, own)).unwrap_or(own));
    let others = site.iter().filter(|s| ours.iter().all(|own| own.id != s.id));
    first.chain(others).collect()
}

/// Reads the site's catalogue, which is not trusted to be well made: an entry
/// with anything wrong is left out, and why is said. The file's name follows
/// from the id, so no two entries can be about one file.
pub fn parse(body: &[u8]) -> Result<(Vec<CatalogSpec>, Vec<String>), String> {
    let entries: Vec<serde_json::Value> = serde_json::from_slice(body).map_err(|e| format!("sent something that isn't a list of add-ons (line {})", e.line()))?;
    let mut specs: Vec<CatalogSpec> = Vec::new();
    let mut wrong = Vec::new();
    if entries.len() > MAX_ENTRIES {
        wrong.push(format!("only the first {MAX_ENTRIES} entries are used"));
    }
    for (i, entry) in entries.into_iter().take(MAX_ENTRIES).enumerate() {
        match checked(entry) {
            Ok(spec) if specs.iter().any(|s| s.id == spec.id) => wrong.push(format!("entry {}: {} is there twice", i + 1, spec.id)),
            Ok(spec) => specs.push(spec),
            Err(why) => wrong.push(format!("entry {}: {why}", i + 1)),
        }
    }
    Ok((specs, wrong))
}

/// An entry of the site's catalogue, if everything in it is as it should be.
fn checked(entry: serde_json::Value) -> Result<CatalogSpec, &'static str> {
    // Not serde's reason, which can quote what the entry holds.
    let mut spec: CatalogSpec = serde_json::from_value(entry).map_err(|_| "something is missing or of the wrong type")?;
    let must = |ok: bool, why| if ok { Ok(()) } else { Err(why) };
    must(is_id(&spec.id), "the id isn't usable")?;
    must(spec.file == format!("{}.lua", spec.id), "the file isn't named after the id")?;
    must(is_version(&spec.version), "the version isn't usable")?;
    must(spec.revlc > 0, "it doesn't say which version of the API it needs")?;
    must(spec.sha256.len() == 64 && spec.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "the hash isn't a SHA-256")?;
    must([&spec.title, &spec.author, &spec.category].iter().all(|t| is_text(t, 60)) && is_text(&spec.description, 200), "a text is empty, too long or has odd characters")?;
    must((1..=MAX_USES).contains(&spec.uses.len()) && spec.uses.iter().all(|u| is_text(&u.text, 120)), "what it does isn't said properly")?;
    let same = |i: usize| spec.uses[..i].iter().any(|u| u.text == spec.uses[i].text);
    must(!(1..spec.uses.len()).any(same), "it says the same thing twice")?;
    // The UI has a stand-in for icons it doesn't know.
    for icon in std::iter::once(&mut spec.icon).chain(spec.uses.iter_mut().map(|u| &mut u.icon)) {
        if icon.len() > 20 || !icon.bytes().all(|b| b.is_ascii_lowercase()) {
            *icon = "puzzle".into();
        }
    }
    Ok(spec)
}

/// Lower case, so that no two are one file on macOS and Windows, and none of
/// the names Windows keeps for devices.
fn is_id(id: &str) -> bool {
    let device = matches!(id, "con" | "prn" | "aux" | "nul") || (id.len() == 4 && (id.starts_with("com") || id.starts_with("lpt")) && id.ends_with(|c: char| c.is_ascii_digit()));
    (1..=40).contains(&id.len()) && id.starts_with(|c: char| c.is_ascii_alphanumeric()) && id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')) && !device
}

fn is_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (1..=4).contains(&parts.len()) && parts.iter().all(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// One line of at most `most` characters, none of which hides or reorders others.
fn is_text(text: &str, most: usize) -> bool {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    !text.trim().is_empty() && text.chars().count() <= most && !text.chars().any(odd)
}

/// Returns true if `candidate` is strictly newer than `current` (comparing
/// dot-separated numeric segments like `1.0.0` vs `1.2.0`).
fn version_is_newer(candidate: &str, current: Option<&str>) -> bool {
    let Some(current) = current else { return false };
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let a = parse(candidate);
    let b = parse(current);
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

/// What's on offer, against what's installed.
pub fn catalog_items(listing: &Listing, site: &[CatalogSpec]) -> Vec<CatalogItem> {
    offers(site)
        .into_iter()
        .map(|spec| {
            let installed_info = listing.extensions.iter().find(|e| e.name.eq_ignore_ascii_case(&spec.file));
            let update_available = spec.fits()
                && installed_info.is_some_and(|info| match &info.version {
                    Some(version) => version_is_newer(&spec.version, Some(version)),
                    None => spec.sha256 != info.hash,
                });
            CatalogItem {
                id: spec.id.clone(),
                file: spec.file.clone(),
                title: spec.title.clone(),
                version: spec.version.clone(),
                author: spec.author.clone(),
                category: spec.category.clone(),
                icon: spec.icon.clone(),
                description: spec.description.clone(),
                installed: installed_info.is_some(),
                active: installed_info.is_some_and(|i| i.active),
                allowed: installed_info.is_some_and(|i| i.allowed),
                available: spec.fits(),
                update_available,
                installed_version: installed_info.and_then(|i| i.version.clone()),
                hash: installed_info.map(|i| i.hash.clone()),
                uses: spec.uses.clone(),
                offered_hash: spec.sha256.clone(),
                built_in: spec.built_in,
            }
        })
        .collect()
}
