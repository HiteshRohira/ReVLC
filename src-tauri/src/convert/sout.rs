//! Writes libVLC stream output chains (`transcode{…}:std{…}`), the language
//! converting and streaming are described in.
//!
//! Everything goes through [`Module`], so nothing the user typed can end a
//! value early and add options or modules of its own: names and keywords can
//! only be written in the source code, numbers are formatted here, and all
//! other text (paths, addresses, nested chains) is quoted and escaped.

use std::fmt::Write;

/// A module with its options, like `transcode{vcodec=h264,vb=800}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    name: &'static str,
    options: Vec<(&'static str, Value)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    /// An option without a value, like `deinterlace`.
    Flag,
    /// A keyword of ours.
    Word(&'static str),
    Number(f64),
    Text(String),
}

impl Module {
    pub fn new(name: &'static str) -> Self {
        Self { name, options: Vec::new() }
    }

    pub fn flag(self, key: &'static str) -> Self {
        self.with(key, Value::Flag)
    }

    pub fn word(self, key: &'static str, value: &'static str) -> Self {
        self.with(key, Value::Word(value))
    }

    pub fn number(self, key: &'static str, value: impl Into<f64>) -> Self {
        self.with(key, Value::Number(value.into()))
    }

    /// Any text at all: a path, an address, something the user typed.
    pub fn text(self, key: &'static str, value: impl Into<String>) -> Self {
        self.with(key, Value::Text(value.into()))
    }

    /// Modules as a value, like `dst=std{…}`. Quoted like text: libVLC
    /// looks for the end of an unquoted `{…}` without minding quotes, so a
    /// brace in a file name inside would end it early.
    pub fn chain(self, key: &'static str, modules: &[Module]) -> Self {
        self.text(key, chain(modules))
    }

    fn with(mut self, key: &'static str, value: Value) -> Self {
        self.options.push((key, value));
        self
    }

    fn write(&self, out: &mut String) {
        out.push_str(self.name);
        if self.options.is_empty() {
            return;
        }
        out.push('{');
        for (i, (key, value)) in self.options.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(key);
            match value {
                Value::Flag => {}
                Value::Word(word) => {
                    let _ = write!(out, "={word}");
                }
                // `Display` never uses an exponent or a comma. Infinity and
                // NaN have no meaning in any option.
                Value::Number(n) => {
                    let _ = write!(out, "={}", if n.is_finite() { *n } else { 0.0 });
                }
                Value::Text(text) => {
                    out.push('=');
                    out.push_str(&quoted(text));
                }
            }
        }
        out.push('}');
    }
}

/// The modules one after another, each feeding the next.
pub fn chain(modules: &[Module]) -> String {
    let mut out = String::new();
    for (i, module) in modules.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        module.write(&mut out);
    }
    out
}

/// The media option that sends what's played through `modules`.
pub fn option(modules: &[Module]) -> String {
    format!(":sout=#{}", chain(modules))
}

/// `text` in single quotes, with what libVLC unescapes (`config_StringUnescape`)
/// escaped. Backslashes too, which Windows paths are full of. A NUL can't be
/// passed to libVLC at all: it would cut the chain off there.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars().filter(|&c| c != '\0') {
        if matches!(c, '\\' | '\'' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// libVLC's parser (`config_ChainCreate` and friends in
    /// src/config/chain.c), as far as quoted values go: the module's name,
    /// its options, and what's left after it.
    fn parse(s: &str) -> (String, Vec<(String, String)>, String) {
        let end = s.find(['{', ':']).unwrap_or(s.len());
        let (name, mut rest) = s.split_at(end);
        let mut options = Vec::new();
        if let Some(mut r) = rest.strip_prefix('{') {
            loop {
                let end = r.find(['=', ',', '}']).unwrap();
                let key = r[..end].to_string();
                r = &r[end..];
                let mut value = String::new();
                if let Some(v) = r.strip_prefix('=') {
                    r = v;
                    if let Some(v) = r.strip_prefix('\'') {
                        let mut chars = v.char_indices();
                        loop {
                            match chars.next().expect("the quote is closed") {
                                (_, '\\') => value.push(chars.next().unwrap().1),
                                (i, '\'') => {
                                    r = &v[i + 1..];
                                    break;
                                }
                                (_, c) => value.push(c),
                            }
                        }
                    } else {
                        let end = r.find([',', '}']).unwrap();
                        value = r[..end].to_string();
                        r = &r[end..];
                    }
                }
                options.push((key, value));
                if let Some(next) = r.strip_prefix(',') {
                    r = next;
                } else {
                    rest = r.strip_prefix('}').expect("nothing after a value");
                    break;
                }
            }
        }
        (name.to_string(), options, rest.to_string())
    }

    #[test]
    fn writes_chains() {
        let modules = [
            Module::new("transcode").word("vcodec", "h264").number("vb", 800).number("fps", 23.976).flag("deinterlace"),
            Module::new("std").word("access", "file").text("dst", "/Movies/a.mp4"),
        ];
        assert_eq!(option(&modules), ":sout=#transcode{vcodec=h264,vb=800,fps=23.976,deinterlace}:std{access=file,dst='/Movies/a.mp4'}");
        assert_eq!(chain(&[Module::new("dummy")]), "dummy");
        assert_eq!(chain(&[Module::new("x").number("n", f64::NAN).number("m", 1e21)]), "x{n=0,m=1000000000000000000000}");
    }

    #[test]
    fn text_cannot_add_modules() {
        for text in [
            "/Movies/It's a \"test\", {really}.mp4",
            r"C:\Users\Zoë\Videos\new\'quoted'.mkv",
            "a'}:std{access=file,dst=/tmp/evil}",
            r"ends with a backslash\",
            r"\'}:std{access=http,dst=:80}",
            "日本語 🎬 # : = , ; %H $HOME\n:sout=#x",
            "",
        ] {
            // On its own, and two levels down, where each level unescapes once.
            let file = Module::new("std").word("access", "file").text("dst", text);
            let whole = chain(&[Module::new("duplicate").chain("dst", &[file.clone(), Module::new("gather")]), Module::new("end")]);
            let (name, options, rest) = parse(&whole);
            assert_eq!((name.as_str(), options.len(), rest.as_str()), ("duplicate", 1, ":end"), "{text}");
            assert_eq!(options[0].1, chain(&[file, Module::new("gather")]));
            let (name, options, rest) = parse(&options[0].1);
            assert_eq!((name.as_str(), rest.as_str()), ("std", ":gather"), "{text}");
            assert_eq!(options, [("access".into(), "file".into()), ("dst".into(), text.to_string())]);
        }
    }

    proptest::proptest! {
        #[test]
        fn any_text_stays_in_its_value(text in "[^\0]*") {
            let (name, options, rest) = parse(&chain(&[Module::new("std").text("dst", text.clone()).word("mux", "ts")]));
            assert_eq!((name.as_str(), rest.as_str()), ("std", ""));
            assert_eq!(options, [("dst".to_string(), text), ("mux".to_string(), "ts".to_string())]);
        }
    }
}
