//! `vlc.strings`: VLC's helpers for URLs, paths and XML text.

/// Decodes `%XX` sequences. Anything that isn't one is kept as it is.
pub fn decode_uri(text: &[u8]) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'%'
            && let (Some(hi), Some(lo)) = (text.get(i + 1).and_then(|&b| hex(b)), text.get(i + 2).and_then(|&b| hex(b)))
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Encodes everything but letters, digits and `-._~`, as VLC does.
pub fn encode_uri_component(text: &[u8]) -> String {
    encode(text, b"-._~")
}

fn encode(text: &[u8], keep: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    for &b in text {
        if b.is_ascii_alphanumeric() || keep.contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A `file://` URL for a path. Something that is a URL already is kept.
pub fn make_uri(path: &str) -> Option<String> {
    if path.contains("://") {
        return Some(path.to_string());
    }
    let path = path.replace('\\', "/");
    // "C:/x" on Windows; anything else must be absolute.
    let windows_drive = path.len() >= 3 && path.as_bytes()[1] == b':' && path.as_bytes()[2] == b'/' && path.as_bytes()[0].is_ascii_alphabetic();
    if windows_drive {
        return Some(format!("file:///{}{}", &path[..2], encode(&path.as_bytes()[2..], b"-._~/")));
    }
    if !path.starts_with('/') {
        return None;
    }
    Some(format!("file://{}", encode(path.as_bytes(), b"-._~/")))
}

/// The path of a `file://` URL.
pub fn make_path(uri: &str) -> Option<String> {
    let rest = uri.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).map(|_| &uri[7..])?;
    // "file://localhost/x" and "file:///x" both name "/x".
    let rest = rest.strip_prefix("localhost").filter(|r| r.is_empty() || r.starts_with('/')).unwrap_or(rest);
    let path = String::from_utf8_lossy(&decode_uri(rest.as_bytes())).into_owned();
    // "/C:/x" on Windows.
    let windows_drive = path.len() >= 4 && path.as_bytes()[0] == b'/' && path.as_bytes()[2] == b':' && path.as_bytes()[1].is_ascii_alphabetic();
    Some(if windows_drive { path[1..].replace('/', "\\") } else { path })
}

/// A URL's parts, as `vlc.strings.url_parse()` returns them.
#[derive(Debug, Default, PartialEq)]
pub struct Url {
    pub protocol: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub option: Option<String>,
}

pub fn url_parse(url: &str) -> Url {
    let mut parts = Url::default();
    let rest = match url.split_once("://") {
        Some((protocol, rest)) => {
            parts.protocol = Some(protocol.to_string());
            rest
        }
        None => {
            parts.path = Some(url.to_string());
            return parts;
        }
    };
    let (rest, option) = match rest.split_once('?') {
        Some((rest, option)) => (rest, Some(option.to_string())),
        None => (rest, None),
    };
    parts.option = option;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], Some(rest[at..].to_string())),
        None => (rest, None),
    };
    parts.path = path;
    let host = match authority.rsplit_once('@') {
        Some((user, host)) => {
            match user.split_once(':') {
                Some((name, password)) => {
                    parts.username = Some(name.to_string());
                    parts.password = Some(password.to_string());
                }
                None => parts.username = Some(user.to_string()),
            }
            host
        }
        None => authority,
    };
    // "[::1]:80" or "host:80".
    let (host, port) = if let Some(inner) = host.strip_prefix('[') {
        match inner.split_once(']') {
            Some((address, rest)) => (address, rest.strip_prefix(':')),
            None => (host, None),
        }
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        }
    };
    if !host.is_empty() {
        parts.host = Some(host.to_string());
    }
    parts.port = port.and_then(|p| p.parse().ok());
    parts
}

/// Turns `&lt;`, `&amp;`, `&#65;` and the like back into characters.
pub fn resolve_xml_special_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').filter(|end| *end <= 10).map(|end| (&rest[1..end], end));
        let character = entity.and_then(|(name, _)| match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let code = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")).map(|h| u32::from_str_radix(h, 16));
                let code = code.or_else(|| name.strip_prefix('#').map(str::parse::<u32>));
                code.and_then(Result::ok).and_then(char::from_u32)
            }
        });
        match (character, entity) {
            (Some(c), Some((_, end))) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escapes `& < > " '` for XML.
pub fn convert_xml_special_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Text in `charset` as UTF-8. Only Latin-1 is converted; UTF-8 and
/// unknown charsets are returned as they are.
pub fn from_charset(charset: &str, text: &[u8]) -> Vec<u8> {
    let charset = charset.to_ascii_lowercase();
    if ["iso-8859-1", "iso8859-1", "latin1", "latin-1", "windows-1252", "cp1252"].contains(&charset.as_str()) {
        text.iter().map(|&b| b as char).collect::<String>().into_bytes()
    } else {
        text.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_and_paths_round_trip() {
        assert_eq!(decode_uri(b"a%20b%2Fc%zz%"), b"a b/c%zz%");
        assert_eq!(encode_uri_component("a b/ç~".as_bytes()), "a%20b%2F%C3%A7~");
        assert_eq!(make_uri("/Movies/A film #1.mkv").as_deref(), Some("file:///Movies/A%20film%20%231.mkv"));
        assert_eq!(make_uri("C:\\Films\\a b.mkv").as_deref(), Some("file:///C:/Films/a%20b.mkv"));
        assert_eq!(make_uri("https://x.org/a").as_deref(), Some("https://x.org/a"));
        assert_eq!(make_uri("relative/file.mkv"), None);
        assert_eq!(make_path("file:///Movies/A%20film%20%231.mkv").as_deref(), Some("/Movies/A film #1.mkv"));
        assert_eq!(make_path("file:///C:/Films/a%20b.mkv").as_deref(), Some("C:\\Films\\a b.mkv"));
        assert_eq!(make_path("https://x.org/a"), None);
        assert_eq!(make_path("FILE:///Movies/a.mkv").as_deref(), Some("/Movies/a.mkv"));
        assert_eq!(make_path("file://localhost/Movies/a.mkv").as_deref(), Some("/Movies/a.mkv"));
        assert_eq!(make_path("file://localhost.lan/a").as_deref(), Some("localhost.lan/a"));
    }

    #[test]
    fn a_url_is_taken_apart() {
        let url = url_parse("https://me:secret@example.org:8443/a/b.mkv?x=1");
        assert_eq!(
            url,
            Url {
                protocol: Some("https".into()),
                username: Some("me".into()),
                password: Some("secret".into()),
                host: Some("example.org".into()),
                port: Some(8443),
                path: Some("/a/b.mkv".into()),
                option: Some("x=1".into()),
            }
        );
        let url = url_parse("http://[::1]/");
        assert_eq!((url.host.as_deref(), url.port, url.path.as_deref()), (Some("::1"), None, Some("/")));
        assert_eq!(url_parse("/just/a/path").path.as_deref(), Some("/just/a/path"));
    }

    #[test]
    fn xml_text_is_escaped_and_resolved() {
        assert_eq!(convert_xml_special_chars("<a href=\"x\">&'</a>"), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;");
        assert_eq!(resolve_xml_special_chars("&lt;b&gt; &amp;amp; &#65;&#x42; &bogus; & end"), "<b> &amp; AB &bogus; & end");
        assert_eq!(from_charset("ISO-8859-1", b"caf\xe9"), "café".as_bytes());
        assert_eq!(from_charset("UTF-8", "café".as_bytes()), "café".as_bytes());
    }
}
