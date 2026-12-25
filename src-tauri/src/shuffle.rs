//! The order a shuffled queue plays in. As in VLC, every item plays once
//! before any plays again, "previous" goes back through what was played, and
//! "next" then comes forward again the same way.
//!
//! VLC shuffles the whole queue at once and starts over when it changes.
//! Here the next item is drawn from those that haven't had their turn when
//! it's needed, which is the same to the user, and leaves the round as it is
//! when items are added, removed or moved.

/// Items are queue positions, kept up to date as the queue changes.
#[derive(Clone, Debug, Default)]
pub struct Round {
    /// What has had its turn in this round, the current item included.
    played: Vec<usize>,
    /// What "previous" goes back through, the latest last.
    behind: Vec<usize>,
    /// What "next" comes forward through after going back, the nearest last.
    ahead: Vec<usize>,
    /// Where "previous" is about to go.
    going_back: Option<usize>,
    /// The current item couldn't play, so "previous" skips it.
    skip: bool,
}

/// Further back than anyone goes: a queue on repeat can play for weeks.
const LONGEST: usize = 1000;

impl Round {
    /// A new round, with `current` playing.
    pub fn start(current: Option<usize>) -> Self {
        Self { played: current.into_iter().collect(), ..Self::default() }
    }

    /// What plays after `current` in a queue of `len`; `None` once the round
    /// is over, unless `again`. None of `failed` is picked: they were just
    /// tried, one after another, and couldn't play.
    pub fn next(&self, len: usize, current: Option<usize>, again: bool, failed: &[usize]) -> Option<usize> {
        if let Some(&i) = self.ahead.iter().rev().find(|i| !failed.contains(i)) {
            return Some(i);
        }
        let fresh: Vec<usize> = (0..len).filter(|i| !self.played.contains(i) && !failed.contains(i)).collect();
        if !fresh.is_empty() {
            return Some(fresh[random_index(fresh.len())]);
        }
        // A new round doesn't start with what the last one ended on, unless
        // there's nothing else.
        let mut all: Vec<usize> = (0..len).filter(|i| again && !failed.contains(i)).collect();
        if all.len() > 1 {
            all.retain(|&i| Some(i) != current);
        }
        (!all.is_empty()).then(|| all[random_index(all.len())])
    }

    /// Where "previous" goes: `play` that next.
    pub fn back(&mut self) -> Option<usize> {
        self.going_back = self.behind.last().copied();
        self.going_back
    }

    /// Notes that the current item couldn't play.
    pub fn failed(&mut self) {
        self.skip = true;
    }

    /// `index` plays now, of a queue of `len`, after `current`.
    pub fn play(&mut self, index: usize, current: Option<usize>, len: usize) {
        let back = self.going_back.take() == Some(index) && self.behind.last() == Some(&index);
        let skip = std::mem::take(&mut self.skip);
        let left = current.filter(|_| !skip);
        if current == Some(index) {
            // Again from the start: its place in the round is the same.
        } else if back {
            self.behind.pop();
            self.ahead.extend(left);
        } else if let Some(at) = self.ahead.iter().rposition(|&i| i == index) {
            self.ahead.truncate(at);
            self.behind.extend(left);
        } else {
            self.ahead.clear();
            self.behind.extend(left);
            // Everything had its turn: this starts another round.
            if (0..len).all(|i| self.played.contains(&i)) {
                self.played.clear();
            }
        }
        if self.behind.len() > LONGEST {
            self.behind.remove(0);
        }
        if !self.played.contains(&index) {
            self.played.push(index);
        }
    }

    /// The queue changed: `to` gives each item's new place, or `None` if it's gone.
    pub fn moved(&mut self, to: impl Fn(usize) -> Option<usize>) {
        for list in [&mut self.played, &mut self.behind, &mut self.ahead] {
            *list = list.iter().filter_map(|&i| to(i)).collect();
        }
        // The same item twice in a row, once what was between them is gone.
        self.behind.dedup();
        self.ahead.dedup();
        self.going_back = None;
    }
}

pub fn random_index(len: usize) -> usize {
    use std::hash::{BuildHasher, RandomState};
    (RandomState::new().hash_one(std::time::SystemTime::now()) % len as u64) as usize
}
