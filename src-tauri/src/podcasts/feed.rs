//! Reading podcast feeds: RSS 2.0 with iTunes tags, and Atom with enclosure
//! links. Feeds come from anywhere, so nothing in one is trusted: broken
//! markup costs as little of the feed as possible, text comes out plain
//! (never HTML), and only http and https addresses are kept.

use std::collections::HashSet;

use quick_xml::Reader;
use quick_xml::escape::resolve_html5_entity;
use quick_xml::events::{BytesStart, Event};
use reqwest::Url;
use serde::{Deserialize, Serialize};

/// Episodes kept from one feed. The longest-running daily shows have a few thousand.
const MAX_EPISODES: usize = 10_000;
/// Bytes read from one element; the rest of a longer one is dropped.
const MAX_TEXT: usize = 64 * 1024;
/// Elements inside each other. Real feeds have about six.
const MAX_DEPTH: usize = 256;
/// Markup errors to read past before giving up on the rest.
pub const MAX_ERRORS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub title: String,
    pub author: String,
    /// Plain text, with line breaks.
    pub description: String,
    /// The artwork's address.
    pub image: String,
    /// Told in order, so its first episode is the one to start with.
    pub serial: bool,
    /// Newest first.
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    /// The media's address, which is also what the history knows it by.
    pub url: String,
    pub title: String,
    /// The start of its description, on one line.
    pub summary: String,
    /// Unix time in ms, when the feed gives a date that can be read.
    pub published: Option<i64>,
    /// In ms, 0 when unknown.
    pub duration: i64,
    pub video: bool,
}

/// An episode as it's being read.
#[derive(Default)]
struct Draft {
    title: String,
    itunes_title: String,
    description: String,
    summary: String,
    content: String,
    published: String,
    updated: String,
    duration: String,
    /// The first media file: its address, and whether it's video.
    media: Option<(String, bool)>,
}

/// Reads a feed. `charset` is what the server said the text is in, and
/// relative addresses are taken from `base`.
pub fn parse(bytes: &[u8], charset: Option<&str>, base: &Url) -> Result<Feed, String> {
    let text = decode(bytes, charset);
    let mut reader = Reader::from_str(&text);
    let config = reader.config_mut();
    // Lenient: `stack` below pairs the tags up, whatever is missing.
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    config.allow_dangling_amp = true;

    let mut feed = Feed::default();
    let mut subtitle = String::new();
    let mut seen = HashSet::new();
    let mut root: Option<String> = None;
    let mut stack: Vec<String> = Vec::new();
    let mut item: Option<Draft> = None;
    // The element whose text is being read: its depth in `stack`, and the text.
    let mut reading: Option<(usize, String)> = None;
    let mut errors = 0;

    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(quick_xml::Error::IllFormed(_)) if errors < MAX_ERRORS => {
                errors += 1;
                continue;
            }
            // Cut short or beyond reading: what came before still counts.
            Err(_) => break,
        };
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.name().as_ref().to_ascii_lowercase();
                if let Some((_, text)) = &mut reading {
                    // HTML put in without escaping it (or Atom's XHTML):
                    // kept as HTML, like the escaped kind.
                    append(text, &format!("<{name}>"));
                } else {
                    root.get_or_insert_with(|| name.clone());
                    if matches!(name.as_str(), "item" | "entry") && item.is_none() && !empty {
                        item = Some(Draft::default());
                    } else {
                        let parent = stack.last().map_or("", String::as_str);
                        attributes(&name, parent, &tag, &mut feed, item.as_mut(), base);
                        if !empty && wanted(&name, parent, item.is_some()) {
                            reading = Some((stack.len(), String::new()));
                        }
                    }
                }
                if !empty {
                    if stack.len() >= MAX_DEPTH {
                        break;
                    }
                    stack.push(name);
                }
            }
            Event::End(tag) => {
                let name = tag.name().as_ref().to_ascii_lowercase();
                // Closes whatever was left open inside it, too. One that was
                // never opened closes nothing.
                let Some(at) = stack.iter().rposition(|open| *open == name) else { continue };
                if let Some((depth, text)) = &mut reading {
                    if at > *depth {
                        append(text, &format!("</{name}>"));
                    } else {
                        let (depth, text) = (*depth, std::mem::take(text));
                        reading = None;
                        let parent = depth.checked_sub(1).map_or("", |p| stack[p].as_str());
                        match &mut item {
                            Some(draft) => draft.set(&stack[depth], text),
                            None => channel_text(&mut feed, &mut subtitle, &stack[depth], parent, text, base),
                        }
                    }
                }
                let ended = stack[at..].iter().any(|open| matches!(open.as_str(), "item" | "entry"));
                stack.truncate(at);
                if ended
                    && let Some(episode) = item.take().and_then(Draft::finish)
                    && seen.insert(episode.url.clone())
                {
                    feed.episodes.push(episode);
                    if feed.episodes.len() >= MAX_EPISODES {
                        break;
                    }
                }
            }
            Event::Text(t) => {
                if let Some((_, text)) = &mut reading {
                    append(text, &t);
                }
            }
            Event::CData(t) => {
                if let Some((_, text)) = &mut reading {
                    append(text, &t);
                }
            }
            Event::GeneralRef(r) => {
                if let Some((_, text)) = &mut reading {
                    match entity(&r) {
                        Some(c) => append(text, &c),
                        None => append(text, &format!("&{};", &*r)),
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    match root.as_deref() {
        Some("rss" | "feed" | "channel" | "rdf:rdf") => {}
        Some("html") => return Err("That address is a web page, not a podcast feed. Look for its RSS link".into()),
        _ => return Err("That address isn't a podcast feed".into()),
    }
    if feed.description.is_empty() {
        feed.description = subtitle;
    }
    newest_first(&mut feed.episodes);
    Ok(feed)
}

/// Adds to an element's text, up to the limit.
fn append(text: &mut String, more: &str) {
    let room = MAX_TEXT.saturating_sub(text.len());
    text.push_str(&more[..more.floor_char_boundary(room)]);
}

/// Whether an element's text is something to keep.
fn wanted(name: &str, parent: &str, in_item: bool) -> bool {
    if in_item {
        return matches!(parent, "item" | "entry")
            && matches!(
                name,
                "title" | "itunes:title" | "description" | "itunes:summary" | "summary" | "content" | "content:encoded" | "pubdate" | "published" | "updated" | "dc:date" | "itunes:duration"
            );
    }
    match parent {
        "channel" | "feed" => matches!(name, "title" | "description" | "subtitle" | "itunes:summary" | "itunes:author" | "itunes:type" | "logo"),
        "image" => name == "url",
        "author" => name == "name",
        _ => false,
    }
}

/// Keeps the text of an element about the podcast itself.
fn channel_text(feed: &mut Feed, subtitle: &mut String, name: &str, parent: &str, text: String, base: &Url) {
    let set = |to: &mut String, text: String| {
        if to.is_empty() {
            *to = text;
        }
    };
    match name {
        "title" => set(&mut feed.title, one_line(&decode_entities(&text), 200)),
        "itunes:author" => set(&mut feed.author, one_line(&decode_entities(&text), 200)),
        // Atom's <author><name>.
        "name" if parent == "author" => set(&mut feed.author, one_line(&decode_entities(&text), 200)),
        "description" | "itunes:summary" => set(&mut feed.description, shorten(plain_text(&text), 5_000)),
        "subtitle" => set(subtitle, shorten(plain_text(&text), 5_000)),
        "itunes:type" => feed.serial = text.trim().eq_ignore_ascii_case("serial"),
        "url" | "logo" => set(&mut feed.image, web_address(&text, base).unwrap_or_default()),
        _ => {}
    }
}

/// Keeps what an element says in its attributes.
fn attributes(name: &str, parent: &str, tag: &BytesStart, feed: &mut Feed, item: Option<&mut Draft>, base: &Url) {
    let attribute = |wanted: &str| {
        tag.html_attributes()
            .with_checks(false)
            .flatten()
            .find(|a| a.key.as_ref().eq_ignore_ascii_case(wanted))
            .map(|a| decode_entities(&a.value).trim().to_string())
            .unwrap_or_default()
    };
    let Some(item) = item else {
        // iTunes' artwork is the large one, so it goes before RSS's <image>.
        if name == "itunes:image"
            && parent == "channel"
            && let Some(image) = web_address(&attribute("href"), base)
        {
            feed.image = image;
        }
        return;
    };
    let (address, kind) = match name {
        "enclosure" => (attribute("url"), attribute("type")),
        "media:content" => {
            let kind = attribute("type");
            (attribute("url"), if kind.is_empty() { format!("{}/", attribute("medium")) } else { kind })
        }
        "link" if attribute("rel").eq_ignore_ascii_case("enclosure") => (attribute("href"), attribute("type")),
        _ => return,
    };
    // <media:content> often repeats the enclosure, or is only a picture.
    if item.media.is_none()
        && is_media(&kind, name == "media:content")
        && let Some(url) = web_address(&address, base)
    {
        item.media = Some((url, kind.to_ascii_lowercase().starts_with("video/")));
    }
}

/// Whether an enclosure's type is something to play. Many feeds get the type
/// wrong or leave it out, so only what's plainly something else is refused,
/// unless `strict`.
fn is_media(kind: &str, strict: bool) -> bool {
    let kind = kind.trim().to_ascii_lowercase();
    if kind.starts_with("audio/") || kind.starts_with("video/") {
        return true;
    }
    !strict && !["image/", "text/", "application/pdf", "application/epub", "application/zip", "application/x-bittorrent"].iter().any(|no| kind.starts_with(no))
}

/// An http or https address from a feed, made absolute.
pub fn web_address(address: &str, base: &Url) -> Option<String> {
    let url = base.join(address.trim()).ok()?;
    let given = !address.trim().is_empty() && url.has_host();
    (given && matches!(url.scheme(), "http" | "https")).then(|| url.to_string())
}

impl Draft {
    fn set(&mut self, name: &str, text: String) {
        let field = match name {
            "title" => &mut self.title,
            "itunes:title" => &mut self.itunes_title,
            "description" => &mut self.description,
            "itunes:summary" | "summary" => &mut self.summary,
            "content" | "content:encoded" => &mut self.content,
            "pubdate" | "published" | "dc:date" => &mut self.published,
            "updated" => &mut self.updated,
            "itunes:duration" => &mut self.duration,
            _ => return,
        };
        if field.trim().is_empty() {
            *field = text;
        }
    }

    /// The episode, if it has something to play.
    fn finish(self) -> Option<Episode> {
        let (url, video) = self.media?;
        let summary = [&self.description, &self.summary, &self.content].iter().map(|text| one_line(&plain_text(text), 240)).find(|s| !s.is_empty()).unwrap_or_default();
        let title = [&self.title, &self.itunes_title].iter().map(|t| one_line(&decode_entities(t), 300)).find(|t| !t.is_empty());
        Some(Episode {
            url,
            title: title.unwrap_or_else(|| if summary.is_empty() { "Untitled episode".into() } else { shorten(summary.clone(), 80) }),
            summary,
            published: date(&self.published).or_else(|| date(&self.updated)),
            duration: duration(&self.duration),
            video,
        })
    }
}

/// Puts the newest first. Most feeds are already; one without a date stays
/// after the one it follows in the feed.
fn newest_first(episodes: &mut Vec<Episode>) {
    let mut last = i64::MAX;
    let mut dated: Vec<(i64, Episode)> = std::mem::take(episodes)
        .into_iter()
        .map(|e| {
            last = e.published.unwrap_or(last);
            (last, e)
        })
        .collect();
    dated.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    episodes.extend(dated.into_iter().map(|(_, e)| e));
}

/// The feed's text, whatever encoding it's in.
pub fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom..]).0.into_owned();
    }
    match bytes {
        [b'<', 0, ..] => return encoding_rs::UTF_16LE.decode(bytes).0.into_owned(),
        [0, b'<', ..] => return encoding_rs::UTF_16BE.decode(bytes).0.into_owned(),
        _ => {}
    }
    // Text that reads as UTF-8 is UTF-8, even if it says it's something else
    // (many do). ISO-2022-JP is the exception: it's all ASCII bytes.
    if !bytes.contains(&0x1b)
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return text.to_string();
    }
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).into_owned();
    let declared = start.split_once("encoding=").and_then(|(_, rest)| {
        let quote = rest.chars().next().filter(|q| matches!(q, '"' | '\''))?;
        rest[1..].split(quote).next()
    });
    let encoding = declared.or(charset).and_then(|label| encoding_rs::Encoding::for_label(label.trim().as_bytes())).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// What `name` in `&name;` stands for.
fn entity(name: &str) -> Option<String> {
    let Some(number) = name.strip_prefix('#') else { return resolve_html5_entity(name).map(String::from) };
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => number.parse(),
    };
    char::from_u32(code.ok()?).map(String::from)
}

/// Splits `&name;…` into what it stands for and the rest.
fn leading_entity(text: &str) -> Option<(String, &str)> {
    // The longest name is 31 letters.
    let end = text.bytes().take(40).position(|b| b == b';')?;
    Some((entity(text.get(1..end)?)?, &text[end + 1..]))
}

/// Replaces entities left in a line of text (feeds often escape twice).
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match leading_entity(rest) {
            Some((c, after)) => {
                out.push_str(&c);
                rest = after;
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Characters that would only garble the page: control characters, and the
/// ones that force text to run the other way.
fn garbles(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Text on one line, at most `max` characters of it.
pub fn one_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ").replace(garbles, "");
    shorten(line, max)
}

fn shorten(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text,
    }
}

/// The text of a description that may be HTML, with its paragraphs, line
/// breaks and list items on lines of their own.
pub fn plain_text(html: &str) -> String {
    let is_tag = |after: &str| after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!'));
    // Without any tags, its line breaks are the writer's own.
    let tagged = html.match_indices('<').any(|(at, _)| is_tag(&html[at + 1..]));
    let mut out = Lines::default();
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        if c == '<' && is_tag(&rest[1..]) {
            let end = if rest.starts_with("<!--") { rest.find("-->").map(|e| e + 3) } else { rest.find('>').map(|e| e + 1) };
            let Some(end) = end else { break };
            let name = rest[1..end].trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default().to_ascii_lowercase();
            let closing = rest[1..].starts_with('/');
            rest = &rest[end..];
            match name.as_str() {
                "script" | "style" if !closing => {
                    let close = format!("</{name}");
                    rest = rest.match_indices("</").find(|(at, _)| rest[*at..].get(..close.len()).is_some_and(|t| t.eq_ignore_ascii_case(&close))).map_or("", |(at, _)| &rest[at..]);
                }
                "br" => out.break_line(1),
                "li" if !closing => {
                    out.break_line(1);
                    out.flush();
                    out.text.push_str("• ");
                }
                "li" | "tr" | "div" => out.break_line(1),
                "p" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "table" => out.break_line(2),
                _ => {}
            }
            continue;
        }
        if c == '&'
            && let Some((decoded, after)) = leading_entity(rest)
        {
            decoded.chars().for_each(|c| out.push(c));
            rest = after;
            continue;
        }
        if c == '\n' && !tagged {
            out.breaks += 1;
        } else {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    out.text
}

/// Text being put together: runs of spaces become one, and there's never
/// more than one empty line, or any at the ends.
#[derive(Default)]
struct Lines {
    text: String,
    space: bool,
    breaks: usize,
}

impl Lines {
    fn break_line(&mut self, lines: usize) {
        self.breaks = self.breaks.max(lines);
    }

    fn flush(&mut self) {
        if self.breaks > 0 {
            // Not between a bullet and its paragraph.
            if !self.text.is_empty() && !self.text.ends_with("• ") {
                self.text.push_str(&"\n\n"[..self.breaks.min(2)]);
            }
            self.space = false;
            self.breaks = 0;
        }
    }

    fn push(&mut self, c: char) {
        if c.is_whitespace() {
            self.space = true;
        } else if !garbles(c) {
            self.flush();
            if std::mem::take(&mut self.space) && !self.text.is_empty() && !self.text.ends_with(['\n', ' ']) {
                self.text.push(' ');
            }
            self.text.push(c);
        }
    }
}

/// "3600", "59:30" or "1:02:03" in ms; 0 if it's none of those.
fn duration(text: &str) -> i64 {
    let parts: Option<Vec<f64>> = text.trim().split(':').map(|p| p.trim().parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)).collect();
    let seconds = parts.filter(|p| p.len() <= 3).map_or(0.0, |p| p.iter().fold(0.0, |total, n| total * 60.0 + n));
    // Longer than ten days is a mistake in the feed.
    if seconds < 864_000.0 { (seconds * 1000.0) as i64 } else { 0 }
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// An RSS date ("Tue, 02 Jan 2024 05:00:00 -0500") or an Atom one
/// ("2024-01-02T05:00:00Z") as Unix time in ms.
fn date(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok()).flatten();
    let (year, month, day, rest) = match text.get(..10).map(|d| d.split('-').map(digits).collect::<Option<Vec<_>>>()) {
        Some(Some(d)) if d.len() == 3 => (d[0], d[1], d[2], text[10..].trim_start_matches(['T', 't', ' ']).to_string()),
        _ => {
            let words: Vec<&str> = text.split([' ', ',', '\t', '\n']).filter(|w| !w.is_empty()).collect();
            let at = words.iter().position(|w| w.get(..3).is_some_and(|m| MONTHS.contains(&m.to_ascii_lowercase().as_str())))?;
            let month = MONTHS.iter().position(|m| words[at][..3].eq_ignore_ascii_case(m))? as i64 + 1;
            // The day comes before the month, or after it ("January 2, 2024").
            let (day, year_at) = match at.checked_sub(1).and_then(|d| digits(words[d])) {
                Some(day) => (day, at + 1),
                None => (digits(words.get(at + 1)?)?, at + 2),
            };
            let year = match digits(words.get(year_at)?)? {
                y @ 0..=69 => y + 2000,
                y @ 70..=99 => y + 1900,
                y => y,
            };
            (year, month, day, words[year_at + 1..].join(" "))
        }
    };
    if !(1990..=2100).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_end = rest.find(|c: char| !matches!(c, '0'..='9' | ':' | '.')).unwrap_or(rest.len());
    let mut clock = rest[..time_end].split(':').map(|n| n.split('.').next().and_then(digits).unwrap_or(0));
    let mut part = |max: i64| clock.next().unwrap_or(0).min(max);
    let seconds = part(23) * 3600 + part(59) * 60 + part(59);
    let zone = zone_minutes(rest[time_end..].trim());
    // Days since 1970: years run from March, so the leap day comes last.
    let y = if month <= 2 { year - 1 } else { year };
    let (era, year_of_era) = (y / 400, y % 400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468;
    Some((days * 86_400 + seconds - zone * 60) * 1000)
}

/// Minutes ahead of UTC: "+0530", "-05:00", "EST". UTC if it can't be read.
fn zone_minutes(zone: &str) -> i64 {
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    if let Some(offset) = zone.strip_prefix(['+', '-']) {
        let digits: String = offset.chars().filter(char::is_ascii_digit).take(4).collect();
        let offset: i64 = digits.parse().unwrap_or(0);
        return sign * if digits.len() > 2 { offset / 100 * 60 + offset % 100 } else { offset * 60 };
    }
    let hours = match zone.to_ascii_uppercase().as_str() {
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        "BST" | "CET" => 1,
        "CEST" => 2,
        _ => 0,
    };
    hours * 60
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(xml: &str) -> Feed {
        parse(xml.as_bytes(), None, &Url::parse("https://example.org/feeds/show.xml").unwrap()).unwrap()
    }

    #[test]
    fn an_rss_feed_with_itunes_tags() {
        let feed = read(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel><item/>
              <title>Q&amp;amp;A &#8212; the show</title>
              <image><url>https://example.org/small.jpg</url><title>Not the title</title></image>
              <itunes:image href="/art.jpg?a=1&amp;b=2"/>
              <itunes:author> The  Hosts </itunes:author>
              <itunes:type>serial</itunes:type>
              <description><![CDATA[<p>First &amp; best.</p><p>Second<br/>line <script>alert(1)</script><b>bold</b></p><ul><li>One</li><li>Two</li></ul>]]></description>
              <item><title>Old</title><pubDate>Mon, 01 Jan 2024 00:00:00 GMT</pubDate>
                <enclosure url="https://cdn.example.org/1.mp3?x=1&amp;y=2" type="audio/mpeg" length="1"/>
                <itunes:duration>1:02:03</itunes:duration></item>
              <item><title><![CDATA[New <3]]></title><pubDate>Tue, 02 Jan 2024 05:00:00 -0500</pubDate>
                <description>&lt;p&gt;About &amp;nbsp; this&lt;/p&gt;&lt;p&gt;one&lt;/p&gt;</description>
                <enclosure url="//cdn.example.org/two words.mp4" type="video/mp4"/><itunes:duration>90</itunes:duration></item>
              <item><title>Same file again</title><enclosure url="https://cdn.example.org/1.mp3?x=1&amp;y=2" type="audio/mpeg"/></item>
              <item><title>Only a post</title><link>https://example.org/post</link></item>
              <item><title>A picture</title><enclosure url="https://example.org/a.jpg" type="image/jpeg"/></item>
              <item><title>Not the web</title><enclosure url="file:///etc/passwd" type="audio/mpeg"/></item>
              <item><title>Script</title><enclosure url="javascript:alert(1)" type="audio/mpeg"/></item>
            </channel></rss>"#,
        );
        assert_eq!((feed.title.as_str(), feed.author.as_str(), feed.serial), ("Q&A — the show", "The Hosts", true));
        assert_eq!(feed.image, "https://example.org/art.jpg?a=1&b=2");
        assert_eq!(feed.description, "First & best.\n\nSecond\nline bold\n\n• One\n• Two");
        assert_eq!(feed.episodes, [
            Episode {
                url: "https://cdn.example.org/two%20words.mp4".into(),
                title: "New <3".into(),
                summary: "About this one".into(),
                published: Some(1_704_189_600_000),
                duration: 90_000,
                video: true,
            },
            Episode { url: "https://cdn.example.org/1.mp3?x=1&y=2".into(), title: "Old".into(), published: Some(1_704_067_200_000), duration: 3_723_000, ..Default::default() },
        ]);
    }

    #[test]
    fn an_atom_feed_with_enclosure_links() {
        let feed = read(
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom show</title><subtitle>About it</subtitle><author><name>Ann</name></author><logo>logo.png</logo>
            <entry><title type="html">One</title><link rel="alternate" href="https://example.org/1"/><link rel="enclosure" type="audio/ogg" href="1.ogg"/>
              <published>2024-02-29T12:30:00.5+05:30</published><updated>2025-01-01T00:00:00Z</updated>
              <source><title>Somewhere else</title></source>
              <content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml"><p>Hello</p><p>there</p></div></content></entry>
            <entry><title>No sound</title><link href="https://example.org/2"/></entry></feed>"#,
        );
        assert_eq!((feed.title.as_str(), feed.author.as_str(), feed.description.as_str()), ("Atom show", "Ann", "About it"));
        assert_eq!(feed.image, "https://example.org/feeds/logo.png");
        assert_eq!(feed.episodes, [Episode {
            url: "https://example.org/feeds/1.ogg".into(),
            title: "One".into(),
            summary: "Hello there".into(),
            published: Some(1_709_190_000_000),
            ..Default::default()
        }]);
    }

    #[test]
    fn broken_feeds_give_what_they_can() {
        let item = |n: u32| format!(r#"<item><title>E{n}</title><enclosure url="https://example.org/{n}.mp3"/></item>"#);
        let titles = |xml: &str| read(xml).episodes.into_iter().map(|e| e.title).collect::<Vec<_>>();
        // Cut off part-way through an episode.
        assert_eq!(titles(&format!("<rss><channel>{}{}<item><title>E3</ti", item(1), item(2))), ["E1", "E2"]);
        // Bare ampersands, unknown entities, unescaped and unclosed HTML, stray closing tags.
        let messy = format!(
            r#"<rss><channel><title>R & B &bogus; more</title></b>{}<item><title>E2</title><description>a<br>b <p>c & d</description><enclosure url="https://example.org/2.mp3?a=1&b=2" type=""></item>{}</channel></rss>"#,
            item(1),
            item(3)
        );
        let feed = read(&messy);
        assert_eq!(feed.title, "R & B &bogus; more");
        assert_eq!(titles(&messy), ["E1", "E2", "E3"]);
        assert_eq!((feed.episodes[1].url.as_str(), feed.episodes[1].summary.as_str()), ("https://example.org/2.mp3?a=1&b=2", "a b c & d"));

        let base = Url::parse("https://example.org").unwrap();
        for not_a_feed in ["", "not xml", "{\"json\": true}", "<!doctype html><html><body>Hi</body></html>", "<opml></opml>"] {
            assert!(parse(not_a_feed.as_bytes(), None, &base).is_err(), "{not_a_feed}");
        }
        // Nested far past anything real: stops instead of keeping track of it all.
        assert!(parse(format!("<rss>{}", "<a>".repeat(100_000)).as_bytes(), None, &base).unwrap().episodes.is_empty());
    }

    #[test]
    fn feeds_in_other_encodings() {
        let title = |bytes: &[u8], charset| parse(bytes, charset, &Url::parse("https://example.org").unwrap()).unwrap().title;
        assert_eq!(title(b"<?xml version='1.0' encoding='ISO-8859-1'?><rss><channel><title>Caf\xe9</title></channel></rss>", None), "Café");
        let (cyrillic, _, _) = encoding_rs::WINDOWS_1251.encode("<rss><channel><title>Подкаст</title></channel></rss>");
        assert_eq!(title(&cyrillic, Some("windows-1251")), "Подкаст");
        // Says one thing and is another.
        assert_eq!(title("<?xml version='1.0' encoding='ISO-8859-1'?><rss><channel><title>Café</title></channel></rss>".as_bytes(), None), "Café");
        let utf16: Vec<u8> = "\u{feff}<rss><channel><title>日本</title></channel></rss>".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(title(&utf16, None), "日本");
    }

    #[test]
    fn dates_and_durations() {
        let day = 1_704_153_600_000; // 2 January 2024
        for text in ["Tue, 02 Jan 2024 00:00:00 +0000", "2 January 2024", "Tue,2 Jan 24 00:00 GMT", "January 2, 2024", "2024-01-02", "2024-01-02 00:00:00", "Mon, 01 Jan 2024 19:00:00 EST", "2024-01-02T05:30:00+05:30"] {
            assert_eq!(date(text), Some(day), "{text}");
        }
        for text in ["", "soon", "Tue, 02 Foo 2024", "0000-00-00", "2024-13-01", "Jan", "日本日本日本日本"] {
            assert_eq!(date(text), None, "{text}");
        }
        assert_eq!([duration("3600"), duration(" 59:30 "), duration("1:00:00"), duration("90.5")], [3_600_000, 3_570_000, 3_600_000, 90_500]);
        assert_eq!([duration(""), duration("45 min"), duration("-5"), duration("1:2:3:4"), duration("99999999999")], [0; 5]);
    }

    #[test]
    fn episodes_are_newest_first_and_undated_ones_keep_their_place() {
        let item = |title: &str, date: &str| format!(r#"<item><title>{title}</title><pubDate>{date}</pubDate><enclosure url="https://example.org/{title}.mp3"/></item>"#);
        let feed = read(&format!("<rss><channel>{}{}{}</channel></rss>", item("old", "1 Jan 2020"), item("undated", ""), item("new", "1 Jan 2024")));
        assert_eq!(feed.episodes.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["new", "old", "undated"]);
    }

    use proptest::prelude::*;

    proptest! {
        /// Bits of feeds in any order, cut anywhere: whatever comes out, it never panics.
        #[test]
        fn no_feed_brings_the_reader_down(
            bits in prop::collection::vec(prop::sample::select(vec![
                "<rss>", "<channel>", "<item>", "</item>", "<title>", "</title>", "<description>", "</description>", "<![CDATA[", "]]>", "<!--", "-->",
                "<enclosure url='https://e.org/a", ".mp3'/>", "<p>", "<li>", "</b", "<script>", "&", "&amp;", "&#x1F600;", "&#0;", "é", "日本", "😀", "<", ">", "\"", " ", "\n",
                "<pubDate>", "</pubDate>", "Tue, 02 Jan 2024 05:00", "-05", "é2024-01-02T", "<itunes:duration>", "</itunes:duration>", "1:02:", "9e99", "text",
            ]), 0..60),
            cut in 0usize..400,
        ) {
            let text = bits.concat();
            let bytes = &text.as_bytes()[..cut.min(text.len())];
            let _ = parse(bytes, None, &Url::parse("https://example.org").unwrap());
            let _ = plain_text(&text);
            let _ = date(&text);
        }
    }
}
