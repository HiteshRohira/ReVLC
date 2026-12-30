//! `string.find`, `match`, `gmatch` and `gsub`, in place of Lua 5.1's own.
//! Those take as long as a pattern makes them, where a script's time limit
//! doesn't reach, and as deep as it makes them, which ends the whole app once
//! the stack is full. These give up at a depth and at the time limit, and
//! are the same otherwise.

use std::cell::Cell;
use std::sync::Arc;

use mlua::{Function, Lua, LuaString, MultiValue, Table, Value};

use super::Watch;

const MAX_CAPTURES: usize = 32;
/// How deep a pattern may go: as later versions of Lua allow.
const MAX_DEPTH: usize = 200;
/// How much is done between two looks at the time.
const CHECK_EVERY: usize = 100_000;

const SPECIALS: &[u8] = b"^$*+?.([%-";

fn err(text: &str) -> mlua::Error {
    mlua::Error::runtime(text)
}

#[derive(Clone, Copy)]
enum Capture {
    /// Its start; its end isn't known yet.
    Open(usize),
    /// An empty one, which stands for its place.
    Place(usize),
    Text(usize, usize),
}

struct Matcher<'a> {
    text: &'a [u8],
    pattern: &'a [u8],
    captures: Vec<Capture>,
    depth: usize,
    done: usize,
    watch: &'a Watch,
}

type Matched = mlua::Result<Option<usize>>;

fn in_class(c: u8, class: u8) -> bool {
    let is = match class.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => c.is_ascii_whitespace() || c == 0x0b,
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return class == c,
    };
    is == class.is_ascii_lowercase()
}

impl<'a> Matcher<'a> {
    fn new(text: &'a [u8], pattern: &'a [u8], watch: &'a Watch) -> Self {
        Self { text, pattern, captures: Vec::new(), depth: 0, done: 0, watch }
    }

    /// Counts work done, and ends it once the script's time is over.
    fn work(&mut self, amount: usize) -> mlua::Result<()> {
        self.done += amount;
        if self.done >= CHECK_EVERY {
            self.done = 0;
            if self.watch.over() {
                return Err(err("the script took too long and was stopped"));
            }
        }
        Ok(())
    }

    /// The end of the class that starts at `p`.
    fn class_end(&self, p: usize) -> mlua::Result<usize> {
        let pattern = self.pattern;
        match pattern[p] {
            b'%' if p + 1 >= pattern.len() => Err(err("malformed pattern (ends with '%')")),
            b'%' => Ok(p + 2),
            b'[' => {
                let mut p = p + 1;
                if pattern.get(p) == Some(&b'^') {
                    p += 1;
                }
                loop {
                    let c = *pattern.get(p).ok_or_else(|| err("malformed pattern (missing ']')"))?;
                    p += 1;
                    if c == b'%' && p < pattern.len() {
                        p += 1;
                    }
                    if pattern.get(p) == Some(&b']') {
                        return Ok(p + 1);
                    }
                }
            }
            _ => Ok(p + 1),
        }
    }

    /// Whether `c` is in the set from `[` at `p` to `]` at `end`.
    fn in_set(&self, c: u8, mut p: usize, end: usize) -> bool {
        let pattern = self.pattern;
        let mut found = true;
        if pattern[p + 1] == b'^' {
            found = false;
            p += 1;
        }
        p += 1;
        while p < end {
            if pattern[p] == b'%' {
                p += 1;
                if in_class(c, pattern[p]) {
                    return found;
                }
            } else if pattern[p + 1] == b'-' && p + 2 < end {
                p += 2;
                if (pattern[p - 2]..=pattern[p]).contains(&c) {
                    return found;
                }
            } else if pattern[p] == c {
                return found;
            }
            p += 1;
        }
        !found
    }

    fn one(&self, s: usize, p: usize, end: usize) -> bool {
        let Some(&c) = self.text.get(s) else { return false };
        match self.pattern[p] {
            b'.' => true,
            b'%' => in_class(c, self.pattern[p + 1]),
            b'[' => self.in_set(c, p, end - 1),
            other => other == c,
        }
    }

    /// Matches the pattern from `p` with the text from `s`: where that ends.
    fn go(&mut self, s: usize, p: usize) -> Matched {
        if self.depth >= MAX_DEPTH {
            return Err(err("the pattern is too complex"));
        }
        self.depth += 1;
        let result = self.items(s, p);
        self.depth -= 1;
        result
    }

    fn items(&mut self, mut s: usize, mut p: usize) -> Matched {
        let pattern = self.pattern;
        loop {
            self.work(1)?;
            let Some(&item) = pattern.get(p) else { return Ok(Some(s)) };
            let next = pattern.get(p + 1).copied();
            match (item, next) {
                (b'(', Some(b')')) => return self.open(s, p + 2, Capture::Place(s)),
                (b'(', _) => return self.open(s, p + 1, Capture::Open(s)),
                (b')', _) => return self.close(s, p + 1),
                (b'%', Some(b'b')) => {
                    let Some(end) = self.balanced(s, p + 2)? else { return Ok(None) };
                    (s, p) = (end, p + 4);
                    continue;
                }
                (b'%', Some(b'f')) => {
                    p += 2;
                    if pattern.get(p) != Some(&b'[') {
                        return Err(err("missing '[' after '%f' in pattern"));
                    }
                    let end = self.class_end(p)?;
                    self.work(end - p)?;
                    let before = if s == 0 { 0 } else { self.text[s - 1] };
                    let after = self.text.get(s).copied().unwrap_or(0);
                    if self.in_set(before, p, end - 1) || !self.in_set(after, p, end - 1) {
                        return Ok(None);
                    }
                    p = end;
                    continue;
                }
                (b'%', Some(n)) if n.is_ascii_digit() => {
                    let (from, to) = match (n as usize).checked_sub(b'1' as usize).and_then(|n| self.captures.get(n)) {
                        Some(&Capture::Text(from, to)) => (from, to),
                        // A place is no text to find again.
                        Some(Capture::Place(_)) => return Ok(None),
                        _ => return Err(err("invalid capture index")),
                    };
                    self.work((to - from) / 16)?;
                    if !self.text[s..].starts_with(&self.text[from..to]) {
                        return Ok(None);
                    }
                    (s, p) = (s + to - from, p + 2);
                    continue;
                }
                (b'$', None) => return Ok((s == self.text.len()).then_some(s)),
                _ => {}
            }
            let end = self.class_end(p)?;
            // A long set takes long to look through.
            self.work((end - p) / 16)?;
            let one = self.one(s, p, end);
            match pattern.get(end) {
                Some(b'?') => {
                    if one && let Some(e) = self.go(s + 1, end + 1)? {
                        return Ok(Some(e));
                    }
                    p = end + 1;
                }
                Some(b'*') => return self.most(s, p, end),
                Some(b'+') => return if one { self.most(s + 1, p, end) } else { Ok(None) },
                Some(b'-') => return self.least(s, p, end),
                _ if !one => return Ok(None),
                _ => (s, p) = (s + 1, end),
            }
        }
    }

    fn most(&mut self, s: usize, p: usize, end: usize) -> Matched {
        let mut to = s;
        while self.one(to, p, end) {
            to += 1;
            self.work(1 + (end - p) / 16)?;
        }
        loop {
            if let Some(e) = self.go(to, end + 1)? {
                return Ok(Some(e));
            }
            if to == s {
                return Ok(None);
            }
            to -= 1;
        }
    }

    fn least(&mut self, mut s: usize, p: usize, end: usize) -> Matched {
        loop {
            if let Some(e) = self.go(s, end + 1)? {
                return Ok(Some(e));
            }
            self.work(1 + (end - p) / 16)?;
            if !self.one(s, p, end) {
                return Ok(None);
            }
            s += 1;
        }
    }

    fn open(&mut self, s: usize, p: usize, capture: Capture) -> Matched {
        if self.captures.len() >= MAX_CAPTURES {
            return Err(err("too many captures"));
        }
        self.captures.push(capture);
        let end = self.go(s, p)?;
        if end.is_none() {
            self.captures.pop();
        }
        Ok(end)
    }

    fn close(&mut self, s: usize, p: usize) -> Matched {
        let open = self.captures.iter().rposition(|c| matches!(c, Capture::Open(_)));
        let Some((i, Capture::Open(from))) = open.map(|i| (i, self.captures[i])) else { return Err(err("invalid pattern capture")) };
        self.captures[i] = Capture::Text(from, s);
        let end = self.go(s, p)?;
        if end.is_none() {
            self.captures[i] = Capture::Open(from);
        }
        Ok(end)
    }

    fn balanced(&mut self, s: usize, p: usize) -> Matched {
        let &[open, close] = self.pattern.get(p..p + 2).and_then(|b| <&[u8; 2]>::try_from(b).ok()).ok_or_else(|| err("unbalanced pattern"))?;
        if self.text.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut depth = 1;
        for (i, &c) in self.text.iter().enumerate().skip(s + 1) {
            if c == close {
                depth -= 1;
                if depth == 0 {
                    self.work(i - s)?;
                    return Ok(Some(i + 1));
                }
            } else if c == open {
                depth += 1;
            }
        }
        self.work(self.text.len() - s)?;
        Ok(None)
    }

    /// The pattern from `p`, tried at `s` on its own.
    fn at(&mut self, s: usize, p: usize) -> Matched {
        self.captures.clear();
        self.go(s, p)
    }

    /// Where the pattern is found as plain text, from `s` on.
    fn plain(&mut self, s: usize) -> Matched {
        let (text, wanted) = (self.text, self.pattern);
        let Some(&first) = wanted.first() else { return Ok(Some(s)) };
        let mut at = s;
        while at + wanted.len() <= text.len() {
            let Some(skip) = text[at..=text.len() - wanted.len()].iter().position(|&c| c == first) else { break };
            self.work(1 + skip / 16 + wanted.len() / 16)?;
            at += skip;
            if text[at..].starts_with(wanted) {
                return Ok(Some(at));
            }
            at += 1;
        }
        Ok(None)
    }

    /// Capture `i`, or for the first when there are none all that matched.
    fn capture(&self, lua: &Lua, i: usize, (from, to): (usize, usize)) -> mlua::Result<Value> {
        let (from, to) = match self.captures.get(i) {
            None if i == 0 => (from, to),
            None => return Err(err("invalid capture index")),
            Some(Capture::Open(_)) => return Err(err("unfinished capture")),
            Some(Capture::Place(at)) => return Ok(Value::Number(*at as f64 + 1.0)),
            Some(&Capture::Text(from, to)) => (from, to),
        };
        lua.create_string(&self.text[from..to]).map(Value::String)
    }

    fn all(&self, lua: &Lua, whole: (usize, usize)) -> mlua::Result<Vec<Value>> {
        (0..self.captures.len().max(1)).map(|i| self.capture(lua, i, whole)).collect()
    }
}

/// `find` and `match`.
fn find(lua: &Lua, watch: &Watch, (text, pattern, init, plain): (LuaString, LuaString, Option<f64>, Option<Value>), finds: bool) -> mlua::Result<MultiValue> {
    let (text, pattern) = (text.as_bytes(), pattern.as_bytes());
    let init = init.unwrap_or(1.0) as i64;
    let start = if init < 0 { init + text.len() as i64 } else { init - 1 }.clamp(0, text.len() as i64) as usize;
    let place = |n: usize| Value::Number(n as f64);
    let plain = plain.is_some_and(|v| !matches!(v, Value::Nil | Value::Boolean(false)));
    let mut m = Matcher::new(&text, &pattern, watch);
    if finds && (plain || !pattern.iter().any(|c| SPECIALS.contains(c))) {
        return Ok(match m.plain(start)? {
            Some(at) => MultiValue::from_vec(vec![place(at + 1), place(at + pattern.len())]),
            None => MultiValue::from_vec(vec![Value::Nil]),
        });
    }
    let anchored = usize::from(pattern.first() == Some(&b'^'));
    for s in start..=text.len() {
        if let Some(e) = m.at(s, anchored)? {
            return Ok(MultiValue::from_vec(match finds {
                false => m.all(lua, (s, e))?,
                true if m.captures.is_empty() => vec![place(s + 1), place(e)],
                true => [place(s + 1), place(e)].into_iter().chain(m.all(lua, (s, e))?).collect(),
            }));
        }
        if anchored == 1 {
            break;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Nil]))
}

fn gmatch(lua: &Lua, watch: &Arc<Watch>, (text, pattern): (LuaString, LuaString)) -> mlua::Result<Function> {
    let (watch, from) = (watch.clone(), Cell::new(0));
    lua.create_function(move |lua, _: MultiValue| {
        let (text, pattern) = (text.as_bytes(), pattern.as_bytes());
        let mut m = Matcher::new(&text, &pattern, &watch);
        for s in from.get()..=text.len() {
            if let Some(e) = m.at(s, 0)? {
                from.set(if e == s { e + 1 } else { e });
                return m.all(lua, (s, e)).map(MultiValue::from_vec);
            }
        }
        from.set(text.len() + 1);
        Ok(MultiValue::new())
    })
}

/// What `with`, a text, says to put in the place of a match.
fn fill(lua: &Lua, m: &Matcher, with: &[u8], whole: (usize, usize), out: &mut Vec<u8>) -> mlua::Result<()> {
    let mut rest = with.iter();
    while let Some(&c) = rest.next() {
        if c != b'%' {
            out.push(c);
            continue;
        }
        match rest.next().copied().unwrap_or(0) {
            b'0' => out.extend_from_slice(&m.text[whole.0..whole.1]),
            n if n.is_ascii_digit() => {
                let value = m.capture(lua, (n - b'1') as usize, whole)?;
                out.extend_from_slice(&lua.coerce_string(value)?.ok_or_else(|| err("invalid capture index"))?.as_bytes());
            }
            other => out.push(other),
        }
    }
    Ok(())
}

fn gsub(lua: &Lua, watch: &Watch, memory: usize, (text, pattern, with, most): (LuaString, LuaString, Value, Option<f64>)) -> mlua::Result<(LuaString, f64)> {
    let (text, pattern) = (text.as_bytes(), pattern.as_bytes());
    let with = match with {
        Value::Number(_) | Value::Integer(_) => Value::String(lua.coerce_string(with)?.ok_or_else(|| err("bad argument #3 to 'gsub'"))?),
        Value::String(_) | Value::Function(_) | Value::Table(_) => with,
        _ => return Err(err("bad argument #3 to 'gsub' (string/function/table expected)")),
    };
    let most = most.unwrap_or(f64::INFINITY).trunc();
    let anchored = usize::from(pattern.first() == Some(&b'^'));
    let mut m = Matcher::new(&text, &pattern, watch);
    let (mut out, mut s, mut n) = (Vec::with_capacity(text.len()), 0, 0.0);
    while n < most {
        let end = m.at(s, anchored)?;
        if let Some(e) = end {
            n += 1.0;
            let was = out.len();
            let value = match &with {
                Value::String(with) => {
                    fill(lua, &m, &with.as_bytes(), (s, e), &mut out)?;
                    None
                }
                Value::Function(f) => Some(f.call::<Value>(MultiValue::from_vec(m.all(lua, (s, e))?))?),
                Value::Table(t) => Some(t.get::<Value>(m.capture(lua, 0, (s, e))?)?),
                _ => None,
            };
            match value {
                None => {}
                Some(Value::Nil | Value::Boolean(false)) => out.extend_from_slice(&text[s..e]),
                Some(v @ (Value::String(_) | Value::Number(_) | Value::Integer(_))) => {
                    out.extend_from_slice(&lua.coerce_string(v)?.ok_or_else(|| err("invalid replacement value"))?.as_bytes());
                }
                Some(v) => return Err(err(&format!("invalid replacement value (a {})", v.type_name()))),
            }
            m.work((out.len() - was) / 16)?;
            // This isn't in Lua's memory, which has its own limit.
            if out.len() > memory {
                return Err(err("not enough memory"));
            }
        }
        match end {
            Some(e) if e > s => s = e,
            _ if s < text.len() => {
                out.push(text[s]);
                s += 1;
            }
            _ => break,
        }
        if anchored == 1 {
            break;
        }
    }
    out.extend_from_slice(&text[s..]);
    Ok((lua.create_string(out)?, n))
}

/// Puts these in the place of Lua's own.
pub(super) fn install(lua: &Lua, watch: &Arc<Watch>, memory: usize) -> mlua::Result<()> {
    let string: Table = lua.globals().get("string")?;
    for (name, finds) in [("find", true), ("match", false)] {
        let watch = watch.clone();
        string.set(name, lua.create_function(move |lua, args| find(lua, &watch, args, finds))?)?;
    }
    let watching = watch.clone();
    let every = lua.create_function(move |lua, args| gmatch(lua, &watching, args))?;
    // Lua 5.0's name for it, which 5.1 still has.
    string.set("gfind", every.clone())?;
    string.set("gmatch", every)?;
    let watch = watch.clone();
    string.set("gsub", lua.create_function(move |lua, args| gsub(lua, &watch, memory, args))?)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use proptest::prelude::*;

    use super::*;

    /// What `code` gives as text, with Lua's own functions and with these.
    fn both(text: &str, pattern: &str, code: &str) -> [String; 2] {
        [false, true].map(|ours| {
            let lua = Lua::new();
            if ours {
                install(&lua, &Watch::new(Duration::from_secs(10)), 1 << 20).unwrap();
            }
            lua.globals().set("s", text).unwrap();
            lua.globals().set("p", pattern).unwrap();
            let show = "local function show(ok, ...) if not ok then return 'error' end local t = {} for i = 1, select('#', ...) do t[i] = type((select(i, ...))) .. ':' .. tostring((select(i, ...))) end return table.concat(t, '|') end ";
            lua.load(format!("{show} return show(pcall(function() {code} end))")).eval::<String>().unwrap()
        })
    }

    const CODES: [&str; 11] = [
        "return s:find(p)",
        "return s:find(p, 3)",
        "return s:find(p, -2)",
        "return s:find(p, 2, true)",
        "return s:match(p)",
        "local t = {} for a, b in s:gmatch(p) do t[#t + 1] = tostring(a) .. ',' .. tostring(b) end return table.concat(t, ';')",
        "return s:gsub(p, '<%0>')",
        "return s:gsub(p, '%1-', 2)",
        "return s:gsub(p, function(a, b) if a ~= 'a' then return b end end)",
        "return s:gsub(p, { a = 'x', ab = false, b = 3 })",
        "return s:gsub(p, '%')",
    ];

    proptest! {
        #![proptest_config(ProptestConfig { cases: 1500, failure_persistence: None, ..ProptestConfig::default() })]
        #[test]
        fn they_do_as_luas_own(
            text in "[ab(). 1%\\-\\]_\u{b}]{0,10}",
            pattern in prop::collection::vec(prop::sample::select(vec![
                "a", "b", ".", "%a", "%A", "%d", "%s", "%w", "%p", "%z", "[ab]", "[^a]", "[%a_]", "[a-b1]", "[]]", "[^]a]", "[a-]", "[%]", "[",
                "*", "+", "-", "?", "(", ")", "()", "(a", "b)", "^", "$", "%", "%%", "%1", "%2", "%b()", "%b", "%f[%a]", "%f", "]", " ",
            ]), 0..6),
            code in prop::sample::select(CODES.to_vec()),
        ) {
            let [own, ours] = both(&text, &pattern.concat(), code);
            prop_assert_eq!(own, ours);
        }
    }

    #[test]
    fn a_pattern_ends_at_a_depth_at_the_time_limit_and_at_the_memory_limit() {
        let lua = Lua::new();
        install(&lua, &Watch::new(Duration::from_millis(200)), 1 << 20).unwrap();
        let fails = |code: &str| lua.load(code).exec().unwrap_err().to_string();
        assert!(fails("string.find(string.rep('a', 400000), string.rep('a?', 400000))").contains("too complex"));
        assert!(fails("string.gsub(string.rep('a', 5000), 'a', string.rep('b', 5000))").contains("memory"));
        let started = std::time::Instant::now();
        assert!(fails("string.find(string.rep('a', 20000), '.-.-.-.-.-b')").contains("took too long"));
        assert!(fails("string.find(string.rep('a', 2e6), string.rep('a', 1e6) .. 'b', 1, true)").contains("took too long"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
