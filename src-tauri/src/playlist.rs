use serde::{Deserialize, Serialize};

use crate::library::natural_cmp;
use crate::shuffle::Round;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Item {
    pub uri: String,
    pub title: String,
    /// Per-item libVLC options, such as ":cdda-track=3".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Whether ReVLC made `options` itself (a disc or capture device), so
    /// libVLC should apply unsafe ones too. Not for options read from files.
    #[serde(skip)]
    pub trusted: bool,
    /// Options the user gave for it, which are trusted whatever `options` are.
    #[serde(skip)]
    pub user_options: Vec<String>,
    /// The id of ReVLC's own stream it plays, when it's one: over when that
    /// is, and at an address that can be anything else's later.
    #[serde(skip)]
    pub stream: Option<u64>,
}

impl Item {
    /// Whether the history is for it, and what's remembered along with it.
    pub fn in_history(&self) -> bool {
        self.stream.is_none() && crate::in_history(&self.uri)
    }

    /// All its options, for saving it to a playlist. They come back as the
    /// playlist's own, untrusted.
    pub fn all_options(&self) -> Vec<String> {
        [&self.options[..], &self.user_options].concat()
    }

    pub fn new(uri: impl Into<String>) -> Self {
        let uri = uri.into();
        let title = if uri.contains("://") { title_for(&uri) } else { crate::meta::display_title(std::path::Path::new(&uri)) };
        Self { title, uri, options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    Title,
    Path,
    Reverse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Playlist {
    pub items: Vec<Item>,
    pub current: Option<usize>,
    pub repeat: Repeat,
    pub shuffle: bool,
    /// What has played since shuffle was turned on, and in what order.
    #[serde(skip)]
    round: Round,
}

/// A readable title for a path or URL until the media reports its own. Never
/// with an address's password: titles are shown, and name files.
pub fn title_for(uri: &str) -> String {
    let uri = &crate::network::strip_credentials(uri);
    if let Some(name) = crate::disc::name_of(uri) {
        return name;
    }
    let trimmed = uri.trim_end_matches('/');
    let last = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let last = last.split(['?', '#']).next().unwrap_or(last);
    if last.is_empty() { uri.to_string() } else { percent_decode(last) }
}

/// Whether `title` is only the web address `uri` or the last part of it: what
/// libVLC reports for a file without a title of its own.
pub fn named_by_address(uri: &str, title: &str) -> bool {
    if !crate::container::source::is_http(uri) {
        return false;
    }
    // With what follows the path, and without: `webcache` leaves that out.
    let last = |address: &str| address.rsplit('/').next().map(str::to_string).unwrap_or_default();
    let names = [last(uri), last(uri.split(['?', '#']).next().unwrap_or(uri))];
    title == uri || title == title_for(uri) || names.iter().any(|name| title == name || title == percent_decode(name))
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Playlist {
    /// Turns shuffle on or off. What's playing counts as the first of the round.
    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        self.round = Round::start(self.current);
    }

    /// Makes `index` the current item, as it starts to play.
    pub fn play(&mut self, index: usize) {
        if self.shuffle {
            self.round.play(index, self.current, self.items.len());
        }
        self.current = Some(index);
    }

    /// Appends items and returns the index of the first one added.
    pub fn add(&mut self, items: Vec<Item>) -> usize {
        let first = self.items.len();
        self.items.extend(items);
        first
    }

    /// Sorts the items, keeping the current one current.
    pub fn sort(&mut self, key: SortKey) {
        let mut items: Vec<(usize, Item)> = std::mem::take(&mut self.items).into_iter().enumerate().collect();
        match key {
            SortKey::Title => items.sort_by(|a, b| natural_cmp(&a.1.title, &b.1.title)),
            SortKey::Path => items.sort_by(|a, b| natural_cmp(&a.1.uri, &b.1.uri)),
            SortKey::Reverse => items.reverse(),
        }
        let mut places = vec![0; items.len()];
        for (place, (was, _)) in items.iter().enumerate() {
            places[*was] = place;
        }
        self.current = self.current.and_then(|c| places.get(c).copied());
        self.round.moved(|i| places.get(i).copied());
        self.items = items.into_iter().map(|(_, item)| item).collect();
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        let removed_current = self.current == Some(index);
        self.current = match self.current {
            Some(c) if c == index => None,
            Some(c) if c > index => Some(c - 1),
            c => c,
        };
        self.round.moved(|i| if i == index { None } else { Some(i - (i > index) as usize) });
        removed_current
    }

    /// Puts `items` in place of the item at `index` (a playlist URL, by
    /// what it lists).
    pub fn replace(&mut self, index: usize, items: Vec<Item>) {
        if index >= self.items.len() || items.is_empty() {
            return;
        }
        let added = items.len();
        self.items.splice(index..=index, items);
        if let Some(c) = self.current.filter(|&c| c > index) {
            self.current = Some(c + added - 1);
        }
        self.round.moved(|i| if i == index { None } else { Some(if i > index { i + added - 1 } else { i }) });
    }

    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        let place = |c: usize| {
            if c == from {
                to
            } else if from < c && to >= c {
                c - 1
            } else if from > c && to <= c {
                c + 1
            } else {
                c
            }
        };
        self.current = self.current.map(place);
        self.round.moved(|i| Some(place(i)));
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.current = None;
        self.round = Round::default();
    }

    /// The item to play after the current one. `auto` is true when the
    /// current item ended by itself (so "repeat one" applies).
    pub fn next_index(&self, auto: bool) -> Option<usize> {
        let len = self.items.len();
        if len == 0 {
            return None;
        }
        if auto && self.repeat == Repeat::One && self.current.is_some() {
            return self.current;
        }
        if self.shuffle {
            // With nothing playing, "next" starts the queue again.
            let again = self.repeat != Repeat::Off || self.current.is_none();
            return self.round.next(len, self.current, again, &[]);
        }
        let Some(cur) = self.current else { return Some(0) };
        if cur + 1 < len {
            Some(cur + 1)
        } else if self.repeat != Repeat::Off {
            Some(0)
        } else {
            None
        }
    }

    /// The item to play after the current one was over by itself. `failed`
    /// holds the items that were over in a row without playing anything,
    /// this one included (empty when it played). An item that failed isn't
    /// repeated, and once every item has failed in a row the queue stops
    /// rather than going round for ever.
    pub fn next_after(&mut self, failed: &[usize]) -> Option<usize> {
        if failed.is_empty() {
            return self.next_index(true);
        }
        self.round.failed();
        let len = self.items.len();
        if self.repeat == Repeat::One || len == 0 {
            return None;
        }
        if failed.len() >= len {
            let set: std::collections::HashSet<usize> = failed.iter().copied().collect();
            if (0..len).all(|i| set.contains(&i)) {
                return None;
            }
        }
        if self.shuffle {
            return self.round.next(len, self.current, self.repeat == Repeat::All, failed);
        }
        self.next_index(true)
    }

    /// The item "previous" goes to: [`Playlist::play`] it next.
    pub fn prev_index(&mut self) -> Option<usize> {
        let len = self.items.len();
        if self.shuffle && len > 0 {
            // At the first item played, start it again.
            return self.round.back().or(self.current).or(Some(0));
        }
        match self.current {
            _ if len == 0 => None,
            Some(0) if self.repeat != Repeat::Off => Some(len - 1),
            Some(0) | None => Some(0),
            Some(c) => Some(c - 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_keeps_current() {
        let mut p = Playlist::default();
        p.add(["/a.mkv", "http://x/list.m3u", "/b.mkv"].map(Item::new).to_vec());
        p.current = Some(2);
        p.replace(1, ["/1.mkv", "/2.mkv"].map(Item::new).to_vec());
        let uris: Vec<_> = p.items.iter().map(|i| i.uri.as_str()).collect();
        assert_eq!(uris, ["/a.mkv", "/1.mkv", "/2.mkv", "/b.mkv"]);
        assert_eq!(p.current, Some(3));
    }

    fn list(n: usize) -> Playlist {
        let mut p = Playlist::default();
        p.add((0..n).map(|i| Item::new(format!("/m/{i}.mkv"))).collect());
        p
    }

    #[test]
    fn sort_keeps_current() {
        let mut p = Playlist::default();
        p.add(["/b/Episode 10.mkv", "/a/Episode 2.mkv", "/c/Episode 1.mkv"].map(Item::new).to_vec());
        p.current = Some(0);
        p.sort(SortKey::Title);
        let titles: Vec<_> = p.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Episode 1.mkv", "Episode 2.mkv", "Episode 10.mkv"]);
        assert_eq!(p.current, Some(2));
        p.sort(SortKey::Path);
        assert_eq!(p.items[0].uri, "/a/Episode 2.mkv");
        assert_eq!(p.current, Some(1));
        p.sort(SortKey::Reverse);
        assert_eq!(p.current, Some(1));
        assert_eq!(p.items[0].uri, "/c/Episode 1.mkv");
    }

    #[test]
    fn titles() {
        assert_eq!(title_for("/Users/a/Movies/My%20Film.mkv"), "My Film.mkv");
        assert_eq!(title_for("https://example.com/live/stream.m3u8?token=1"), "stream.m3u8");
        assert_eq!(title_for("https://example.com/"), "example.com");
        assert_eq!(title_for("rtsp://me:p%40ss@cam.local:554"), "cam.local:554");
    }

    #[test]
    fn a_name_that_is_only_the_address_is_told_apart() {
        let uri = "https://example.com/show/part%201.mp3?aid=rss%2Ffeed";
        for title in ["part 1.mp3", "part%201.mp3?aid=rss%2Ffeed", "part 1.mp3?aid=rss/feed"] {
            assert!(named_by_address(uri, title), "{title}");
        }
        assert!(!named_by_address(uri, "Part one"));
        // As the local address in `webcache` ends, which has no query.
        assert!(named_by_address(uri, "part%201.mp3"));
        let nested = "https://example.com/ep%201.mp3?from=https://example.org/feed";
        for title in ["ep%201.mp3", "ep 1.mp3", "feed", nested] {
            assert!(named_by_address(nested, title), "{title}");
        }
        assert!(named_by_address("https://example.com/live/", "https://example.com/live/"));
        assert!(!named_by_address("/music/a.mp3", "a.mp3"));
    }

    #[test]
    fn what_played_goes_on_as_before() {
        let mut p = list(3);
        p.current = Some(2);
        assert_eq!(p.next_after(&[]), None);
        p.repeat = Repeat::All;
        assert_eq!(p.next_after(&[]), Some(0));
        p.repeat = Repeat::One;
        assert_eq!(p.next_after(&[]), Some(2));
    }

    #[test]
    fn what_failed_is_not_repeated() {
        let mut p = list(3);
        p.current = Some(0);
        // The next item gets its turn.
        assert_eq!(p.next_after(&[0]), Some(1));
        p.repeat = Repeat::One;
        assert_eq!(p.next_after(&[0]), None);
        // Round and round a queue where nothing plays: stop after one lap.
        p.repeat = Repeat::All;
        p.current = Some(2);
        assert_eq!(p.next_after(&[1, 2]), Some(0));
        assert_eq!(p.next_after(&[1, 2, 0]), None);
        // Shuffle picks among what hasn't failed, and stops once nothing is left.
        p.set_shuffle(true);
        assert!(p.next_after(&[2]).is_some_and(|i| i != 2));
        assert_eq!(p.next_after(&[1, 2, 0]), None);
        // One item on repeat, or none at all.
        let mut one = list(1);
        one.current = Some(0);
        one.repeat = Repeat::All;
        assert_eq!(one.next_after(&[0]), None);
        assert_eq!(Playlist::default().next_after(&[0]), None);
    }

    /// Plays what comes next until the queue ends, or `most` items.
    fn play_on(p: &mut Playlist, most: usize) -> Vec<usize> {
        let mut order = Vec::new();
        while order.len() < most
            && let Some(i) = p.next_index(true)
        {
            p.play(i);
            order.push(i);
        }
        order
    }

    fn sorted(mut order: Vec<usize>) -> Vec<usize> {
        order.sort_unstable();
        order
    }

    #[test]
    fn shuffle_plays_each_item_once_and_ends() {
        for _ in 0..20 {
            let mut p = list(8);
            p.play(3);
            p.set_shuffle(true);
            assert_eq!(sorted(play_on(&mut p, 100)), [0, 1, 2, 4, 5, 6, 7]);
            // The next button has nothing left either.
            assert_eq!(p.next_index(false), None);
            // Turning Repeat on goes on with another round.
            p.repeat = Repeat::All;
            assert!(p.next_index(true).is_some());
        }
        let mut one = list(1);
        one.play(0);
        one.set_shuffle(true);
        assert_eq!(one.next_index(true), None);
    }

    #[test]
    fn shuffle_on_repeat_starts_new_rounds() {
        let mut p = list(4);
        p.repeat = Repeat::All;
        p.set_shuffle(true);
        let order = play_on(&mut p, 40);
        for round in order.chunks(4) {
            assert_eq!(sorted(round.to_vec()), [0, 1, 2, 3]);
        }
        assert!(order.windows(2).all(|w| w[0] != w[1]), "the same item twice in a row: {order:?}");
        // One item alone does repeat.
        let mut one = list(1);
        one.repeat = Repeat::All;
        one.set_shuffle(true);
        assert_eq!(play_on(&mut one, 3), [0, 0, 0]);
    }

    #[test]
    fn previous_goes_back_through_what_was_shuffled() {
        let mut p = list(6);
        p.set_shuffle(true);
        let order = play_on(&mut p, 4);
        for &was in order[..3].iter().rev() {
            assert_eq!(p.prev_index(), Some(was));
            p.play(was);
        }
        // The first one starts again; from there "next" comes back the same way.
        assert_eq!(p.prev_index(), Some(order[0]));
        p.play(order[0]);
        assert_eq!(play_on(&mut p, 3), order[1..]);
        // And then on to the two that are left.
        let mut rest = play_on(&mut p, 10);
        rest.extend(&order);
        assert_eq!(sorted(rest), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn picking_an_item_keeps_the_shuffled_round() {
        let mut p = list(5);
        p.set_shuffle(true);
        let order = play_on(&mut p, 2);
        let picked = (0..5).find(|i| !order.contains(i)).unwrap();
        p.play(picked);
        assert_eq!(play_on(&mut p, 10).len(), 2);
    }

    #[test]
    fn a_shuffled_round_follows_changes_to_the_queue() {
        let uri = |p: &Playlist, i: usize| p.items[i].uri.clone();
        let mut p = list(6);
        p.set_shuffle(true);
        let first = play_on(&mut p, 3);
        let mut played: Vec<String> = first.iter().map(|&i| uri(&p, i)).collect();
        // Reorder, drop one that had its turn, add two more.
        p.move_item(0, 5);
        p.sort(SortKey::Reverse);
        let gone = played.remove(0);
        p.remove(p.items.iter().position(|i| i.uri == gone).unwrap());
        p.add(["/new/1.mkv", "/new/2.mkv"].map(Item::new).to_vec());
        let back = p.prev_index().unwrap();
        assert_eq!(uri(&p, back), played[0]);
        // Only what hasn't played yet, the new ones too.
        let rest: Vec<String> = play_on(&mut p, 100).into_iter().map(|i| uri(&p, i)).collect();
        assert_eq!(rest.len(), 5);
        assert!(rest.iter().all(|u| !played.contains(u)), "{played:?} then {rest:?}");
    }

    #[test]
    fn shuffle_gives_every_item_a_turn_after_failures() {
        for _ in 0..50 {
            let mut p = list(4);
            p.set_shuffle(true);
            p.play(3);
            p.play(0);
            assert!(matches!(p.next_after(&[0]), Some(1 | 2)));
            p.play(1);
            assert_eq!(p.next_after(&[0, 1]), Some(2));
            p.play(2);
            // "Previous" passes by the ones that couldn't play.
            assert_eq!(p.prev_index(), Some(3));
            // The round is over; on repeat, the one that did play is next.
            assert_eq!(p.next_after(&[0, 1, 2]), None);
            p.repeat = Repeat::All;
            assert_eq!(p.next_after(&[0, 1, 2]), Some(3));
        }
    }

    #[test]
    fn next_and_repeat() {
        let mut p = list(3);
        p.current = Some(2);
        assert_eq!(p.next_index(true), None);
        p.repeat = Repeat::All;
        assert_eq!(p.next_index(true), Some(0));
        p.repeat = Repeat::One;
        assert_eq!(p.next_index(true), Some(2));
        assert_eq!(p.next_index(false), Some(0));
    }

    #[test]
    fn move_keeps_current() {
        let mut p = list(4);
        p.current = Some(1);
        p.move_item(0, 3);
        assert_eq!(p.current, Some(0));
        p.move_item(0, 2);
        assert_eq!(p.current, Some(2));
        p.move_item(3, 0);
        assert_eq!(p.current, Some(3));
    }

    #[test]
    fn remove_adjusts_current() {
        let mut p = list(3);
        p.current = Some(2);
        assert!(!p.remove(0));
        assert_eq!(p.current, Some(1));
        assert!(p.remove(1));
        assert_eq!(p.current, None);
    }
}
