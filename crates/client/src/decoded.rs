//! Pictures that are decoded to be shown: a small file can hold a large
//! picture, and many of them would take all the memory. What they take
//! together is bounded, and those not shown for the longest give their room.

use std::collections::HashMap;
use std::hash::Hash;

/// The pictures that are decoded, by `K`.
pub struct Decoded<K> {
    /// Most bytes they take together.
    most: usize,
    taken: usize,
    /// What each takes, and the turn it last showed at.
    all: HashMap<K, (usize, u64)>,
}

impl<K: Copy + Hash + Ord> Decoded<K> {
    pub fn new(most: usize) -> Self {
        Self {
            most,
            taken: 0,
            all: HashMap::new(),
        }
    }

    /// Bytes they take together.
    pub fn taken(&self) -> usize {
        self.taken
    }

    /// This one shows at this turn, if it is decoded.
    pub fn shown(&mut self, key: K, turn: u64) -> bool {
        let one = self.all.get_mut(&key);
        one.map(|(_, last)| *last = turn).is_some()
    }

    /// The room there is for one more, with that of those that `may_go`,
    /// given the turn they last showed at.
    pub fn room(&self, may_go: impl Fn(K, u64) -> bool) -> usize {
        let theirs = (self.all.iter())
            .filter(|(k, (_, last))| may_go(**k, *last))
            .map(|(_, (size, _))| *size);
        self.most.saturating_sub(self.taken) + theirs.sum::<usize>()
    }

    /// Room for one of `size` bytes, which shows at `turn`. Those that
    /// `may_go` give theirs if it takes that, the longest not shown first:
    /// they are returned, with what they took and the turn they last showed
    /// at. `None`, and all stay, when that is not enough.
    pub fn admit(
        &mut self,
        key: K,
        size: usize,
        turn: u64,
        may_go: impl Fn(K, u64) -> bool,
    ) -> Option<Vec<(K, usize, u64)>> {
        self.remove(key);
        if self.room(&may_go) < size {
            return None;
        }
        let mut order: Vec<(u64, K)> = (self.all.iter())
            .filter(|(k, (_, last))| may_go(**k, *last))
            .map(|(k, (_, last))| (*last, *k))
            .collect();
        order.sort_unstable();
        let mut gone = Vec::new();
        for (_, k) in order {
            if self.most - self.taken >= size {
                break;
            }
            gone.extend(self.remove(k));
        }
        self.all.insert(key, (size, turn));
        self.taken += size;
        Some(gone)
    }

    /// It is decoded no more: what it took and the turn it last showed at, if
    /// it was.
    pub fn remove(&mut self, key: K) -> Option<(K, usize, u64)> {
        let (size, last) = self.all.remove(&key)?;
        self.taken -= size;
        Some((key, size, last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(_: u8, _: u64) -> bool {
        true
    }

    #[test]
    fn pictures_are_decoded_while_there_is_room() {
        let mut d = Decoded::new(10);
        assert_eq!(d.admit(1, 4, 1, all), Some(vec![]));
        assert_eq!(d.admit(2, 6, 1, all), Some(vec![]));
        assert_eq!(d.taken(), 10);
        assert_eq!(d.room(all), 10);
        assert_eq!(d.room(|key, _| key == 1), 4);
        assert_eq!(d.room(|_, _| false), 0);
        assert_eq!(d.admit(3, 11, 1, all), None, "larger than all the room");
        assert_eq!(d.taken(), 10, "the others stay");
        assert_eq!(d.remove(1), Some((1, 4, 1)));
        assert_eq!(d.remove(1), None);
        assert_eq!(d.taken(), 6);
        assert_eq!(d.admit(3, 4, 1, all), Some(vec![]));
    }

    #[test]
    fn the_longest_not_shown_give_their_room_and_no_more_than_it_takes() {
        let mut d = Decoded::new(10);
        for (key, turn) in [(1, 3), (2, 1), (3, 2), (4, 4)] {
            assert_eq!(d.admit(key, 2, turn, all), Some(vec![]));
        }
        // 2 free, and those of turns 1 and 2
        assert_eq!(d.admit(5, 6, 5, all), Some(vec![(2, 2, 1), (3, 2, 2)]));
        assert_eq!(d.taken(), 10);
        assert!(d.shown(1, 6));
        assert!(!d.shown(9, 6));
        assert_eq!(d.admit(6, 1, 6, all), Some(vec![(4, 2, 4)]));
        assert_eq!(d.taken(), 9);
        assert_eq!(d.admit(7, 1, 6, all), Some(vec![]), "it fits as it is");
        assert_eq!(d.admit(8, 10, 7, all).map(|g| g.len()), Some(4));
        assert_eq!(d.taken(), 10);
    }

    #[test]
    fn those_that_may_not_go_stay_and_then_nothing_changes() {
        let mut d = Decoded::new(10);
        for key in 1..=5 {
            d.admit(key, 2, u64::from(key), all).unwrap();
        }
        let before = |turn| move |_, last| last < turn;
        assert_eq!(d.room(before(3)), 4);
        assert_eq!(d.admit(6, 6, 9, before(3)), None, "two may go, not three");
        assert_eq!(d.taken(), 10);
        assert_eq!(
            d.admit(6, 4, 9, before(3)),
            Some(vec![(1, 2, 1), (2, 2, 2)])
        );
        let but = |kept| move |key, _| key != kept;
        assert_eq!(d.admit(7, 2, 9, but(3)), Some(vec![(4, 2, 4)]));
        assert_eq!(d.taken(), 10);
    }

    #[test]
    fn one_decoded_again_counts_once() {
        let mut d = Decoded::new(10);
        d.admit(1, 6, 1, all).unwrap();
        assert_eq!(d.admit(1, 8, 2, all), Some(vec![]));
        assert_eq!(d.taken(), 8);
        assert_eq!(d.remove(1), Some((1, 8, 2)));
        assert_eq!(d.taken(), 0);
    }
}
