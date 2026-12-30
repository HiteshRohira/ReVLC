//! Property tests: the parsers and the history checked against many
//! generated inputs (proptest), not just the hand-picked ones in each
//! module's tests. A failure prints the smallest input that breaks it.

use crate::history::History;
use crate::playlist::{Item, Playlist, SortKey};
use crate::playlist_file::{file_uri, file_uri_path, native_path, read, write};
use proptest::prelude::*;
use std::path::PathBuf;

/// A path segment with spaces, punctuation and non-Latin letters, but none
/// of the characters a file name can't hold.
fn segment() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 _.,'()\\[\\]#%&+=!@~ÄéÜñ視頻テスト😀-]{1,16}".prop_filter("a real name", |s| {
        let t = s.trim();
        !t.is_empty() && t != "." && t != ".." && !s.ends_with(['.', ' ']) && !s.starts_with(' ')
    })
}

fn absolute_path() -> impl Strategy<Value = String> {
    prop::collection::vec(segment(), 1..5).prop_map(|parts| {
        let joined = parts.join("/");
        if cfg!(windows) { format!("C:/{joined}.mkv") } else { format!("/{joined}.mkv") }
    })
}

/// A title as a player shows it: one line, no surrounding spaces.
fn title() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 ,.:;'\"&<>!?#=/ÄéÜñ視頻テスト😀-]{1,30}".prop_map(|t| t.trim().to_string()).prop_filter("non-empty", |t| !t.is_empty())
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("revlc-prop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    #[test]
    fn a_file_uri_names_the_same_path(path in absolute_path()) {
        let uri = file_uri(&path);
        prop_assert!(uri.is_ascii(), "{uri}");
        prop_assert_eq!(file_uri_path(&uri), Some(native_path(path)));
    }

    #[test]
    fn saved_playlists_read_back_the_same(
        entries in prop::collection::vec((absolute_path(), title()), 1..6),
        format in prop::sample::select(vec!["m3u", "m3u8", "pls", "xspf"]),
    ) {
        let items: Vec<Item> = entries.iter().map(|(p, t)| Item { title: t.clone(), ..Item::new(native_path(p.clone())) }).collect();
        let file = temp(&format!("list-{}.{format}", rand_suffix(&entries)));
        write(&file, &items).unwrap();
        let back = read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        prop_assert_eq!(back.len(), items.len());
        for (a, b) in items.iter().zip(&back) {
            prop_assert_eq!(&a.uri, &b.uri);
            prop_assert_eq!(&a.title, &b.title);
        }
    }

    #[test]
    fn the_history_stays_consistent(ops in prop::collection::vec((0u8..5, 0usize..8, 0i64..10_000_000, 0i64..10_000_000), 1..120)) {
        let dir = temp(&format!("history-{}", rand_suffix(&ops)));
        let mut h = History::load(dir.clone(), dir.join("cache"));
        let uri = |n: usize| format!("file:///videos/{n}.mkv");
        for &(op, n, a, b) in &ops {
            match op {
                0 => h.touch(&uri(n), "t"),
                1 => h.update(&uri(n), a, b),
                2 => h.finish(&uri(n), 0),
                3 => h.remove(&uri(n)),
                _ => h.set_title(&uri(n), "renamed"),
            }
        }
        let list = h.list();
        let mut uris: Vec<&str> = list.iter().map(|e| e.entry.uri.as_str()).collect();
        prop_assert!(list.len() <= 60);
        uris.sort();
        uris.dedup();
        prop_assert_eq!(uris.len(), list.len(), "each file once");
        for e in &list {
            let resume = h.resume_point(&e.entry.uri);
            if e.entry.finished {
                prop_assert_eq!(resume, None, "a finished file offers no resume");
            }
            if let Some(at) = resume {
                prop_assert!(at > 0 && at < e.entry.length);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever happens between a clear and its undo, that brings back what
    /// the clear took out and changes nothing else.
    #[test]
    fn undoing_a_clear_changes_nothing_else(ops in prop::collection::vec((0u8..9, 0usize..12), 1..40)) {
        let uris = |p: &Playlist| p.items.iter().map(|i| i.uri.clone()).collect::<Vec<_>>();
        let current = |p: &Playlist| p.current.map(|c| p.items[c].uri.clone());
        let mut p = Playlist::default();
        p.set_shuffle(true);
        let mut added = 0;
        let mut clears: Vec<(u64, Vec<String>)> = Vec::new();
        let mut had_turn = std::collections::HashSet::new();
        // Added again, so it can have a turn as each.
        let mut again = std::collections::HashSet::new();
        for (step, (op, n)) in ops.into_iter().enumerate() {
            let before = uris(&p);
            match op {
                0 | 1 => {
                    p.add((0..=n % 3).map(|i| Item::new(format!("/{}", added + i))).collect());
                    added += 1 + n % 3;
                }
                // One there was, which may have been cleared: it gets another turn.
                2 if n < added && current(&p) != Some(format!("/{n}")) => {
                    p.enqueue(vec![Item::new(format!("/{n}"))]);
                    again.insert(format!("/{n}"));
                }
                3 | 4 if p.current.is_none() || before.iter().any(|uri| !had_turn.contains(uri)) => {
                    if let Some(i) = p.next_index(true) {
                        // Only once stopped, with nothing left: another round.
                        if before.iter().all(|uri| had_turn.contains(uri)) {
                            had_turn.retain(|uri| !before.contains(uri));
                        }
                        prop_assert!(again.contains(&before[i]) || !had_turn.contains(&before[i]), "played twice");
                        p.play(i);
                        had_turn.insert(before[i].clone());
                    }
                }
                5 if !before.is_empty() => { p.remove(n % before.len()); }
                6 if !before.is_empty() => if n % 4 == 0 { p.sort(SortKey::Reverse) } else { p.move_item(n % before.len(), n / 2 % before.len()) },
                7 => {
                    let was = current(&p);
                    if p.clear_others(step as u64) > 0 {
                        prop_assert_eq!(current(&p), was.clone());
                        clears.push((step as u64, before.into_iter().filter(|uri| Some(uri) != was.as_ref()).collect()));
                    }
                }
                8 if !clears.is_empty() => {
                    let (id, removed) = clears.remove(n % clears.len());
                    let was = current(&p);
                    p.restore(id);
                    let after = uris(&p);
                    prop_assert_eq!(current(&p), was);
                    prop_assert_eq!(after.iter().filter(|uri| before.contains(uri)).cloned().collect::<Vec<_>>(), before.clone(), "the rest as it was");
                    let back: Vec<String> = after.into_iter().filter(|uri| !before.contains(uri)).collect();
                    prop_assert_eq!(back, removed.into_iter().filter(|uri| !before.contains(uri)).collect::<Vec<_>>(), "in the same order");
                }
                _ => {}
            }
        }
    }

    #[test]
    fn any_command_line_parses(args in prop::collection::vec("\\PC{0,24}", 0..8)) {
        let cli = crate::cli::parse(args);
        prop_assert!(cli.files.len() <= 8);
    }
}

/// A file name suffix that differs between cases running at once.
fn rand_suffix<T: std::fmt::Debug>(v: &T) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{v:?}").hash(&mut h);
    std::thread::current().id().hash(&mut h);
    format!("{:x}", h.finish())
}
