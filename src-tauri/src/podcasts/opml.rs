//! OPML, the format podcast apps swap subscription lists in.

use quick_xml::Reader;
use quick_xml::escape::escape;
use quick_xml::events::Event;

use super::feed::decode_entities;

/// The feeds an OPML file lists, as (address, title), whatever folders
/// they're in.
pub fn read(text: &str) -> Vec<(String, String)> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    let mut feeds = Vec::new();
    while let Ok(event) = reader.read_event() {
        let tag = match event {
            Event::Start(tag) | Event::Empty(tag) if tag.name().as_ref().eq_ignore_ascii_case("outline") => tag,
            Event::Eof => break,
            _ => continue,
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
    }
}
