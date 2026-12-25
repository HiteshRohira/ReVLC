//! OPML, the format podcast apps swap subscription lists in.

use quick_xml::Reader;
use quick_xml::escape::escape;
use quick_xml::events::Event;

use super::feed::{MAX_ERRORS, decode_entities};

/// The feeds an OPML file lists, as (address, title), whatever folders
/// they're in.
pub fn read(text: &str) -> Vec<(String, String)> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    config.allow_dangling_amp = true;
    let mut feeds = Vec::new();
    let mut errors = 0;
    loop {
        let tag = match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) if tag.name().as_ref().eq_ignore_ascii_case("outline") => tag,
            Ok(Event::Eof) => break,
            Ok(_) => continue,
            // As lenient as with feeds: the rest of the list still counts.
            Err(quick_xml::Error::IllFormed(_)) if errors < MAX_ERRORS => {
                errors += 1;
                continue;
            }
            Err(_) => break,
        };
        let attribute = |name: &str| {
            tag.html_attributes()
                .with_checks(false)
                .flatten()
                .find(|a| a.key.as_ref().eq_ignore_ascii_case(name))
                .map(|a| decode_entities(&a.value))
                .filter(|v| !v.trim().is_empty())
        };
        if let Some(url) = attribute("xmlUrl") {
            feeds.push((url, attribute("title").or_else(|| attribute("text")).unwrap_or_default()));
        }
    }
    feeds
}

pub fn write<'a>(feeds: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\">\n  <head><title>Podcasts from ReVLC</title></head>\n  <body>\n");
    for (url, title) in feeds {
        out.push_str(&format!("    <outline type=\"rss\" text=\"{0}\" title=\"{0}\" xmlUrl=\"{1}\"/>\n", escape(title), escape(url)));
    }
    out.push_str("  </body>\n</opml>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_back_the_same_and_folders_are_looked_into() {
        let feeds = [("https://example.org/a?x=1&y=2", "Q&A \"live\""), ("https://example.org/b", "Б")];
        assert_eq!(read(&write(feeds.into_iter())), feeds.map(|(u, t)| (u.to_string(), t.to_string())));
        let nested = r#"<opml><body><outline text="News"><outline text="One" xmlURL="https://example.org/1"></outline></outline><outline text="no feed"/></body></opml>"#;
        assert_eq!(read(nested), [("https://example.org/1".to_string(), "One".to_string())]);
        assert!(read("not opml").is_empty());
        let broken = r#"<opml><head><title>Q & A</title></head><body>&<outline text="A & B" xmlUrl="https://example.org/1?a=1&b=2"/></><outline text="Two" xmlUrl="https://example.org/2"/></body></opml>"#;
        assert_eq!(read(broken), [("https://example.org/1?a=1&b=2", "A & B"), ("https://example.org/2", "Two")].map(|(u, t)| (u.to_string(), t.to_string())));
    }
}
