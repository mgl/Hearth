//! The messages already taken, so that none is taken twice.
//!
//! Proved in Lean, from this code: see `formal/README.md`.

use crate::api::MsgId;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::{HashSet, VecDeque};

/// How many ids are kept.
const SEEN_IDS: usize = 20_000;

/// The ids of the last [`SEEN_IDS`] messages; the oldest makes room.
#[derive(Clone, Default, Deserialize)]
#[serde(from = "VecDeque<MsgId>")]
pub struct Seen {
    ids: VecDeque<MsgId>,
    /// The same, to find one fast.
    set: HashSet<MsgId>,
}

impl From<VecDeque<MsgId>> for Seen {
    fn from(ids: VecDeque<MsgId>) -> Self {
        let set = ids.iter().copied().collect();
        Self { ids, set }
    }
}

impl Serialize for Seen {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.ids.serialize(s)
    }
}

impl Seen {
    /// The oldest first.
    pub fn ids(&self) -> &VecDeque<MsgId> {
        &self.ids
    }
}

#[cfg(any(test, fuzzing))]
impl Seen {
    /// Whether the two hold the same.
    pub fn consistent(&self) -> bool {
        self.ids.len() == self.set.len() && self.ids.iter().all(|id| self.set.contains(id))
    }
}

/// Whether `id` is remembered.
pub fn contains(known: &Seen, id: &MsgId) -> bool {
    known.set.contains(id)
}

/// Remembers `id`. False if it already was.
pub fn mark(known: &mut Seen, id: MsgId) -> bool {
    if !known.set.insert(id) {
        return false;
    }
    known.ids.push_back(id);
    if known.ids.len() > SEEN_IDS
        && let Some(old) = known.ids.pop_front()
    {
        known.set.remove(&old);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> MsgId {
        (n as u128).to_le_bytes()
    }

    #[test]
    fn message_ids_are_new_once_and_the_oldest_are_forgotten() {
        let mut seen = Seen::default();
        for n in 0..SEEN_IDS {
            assert!(mark(&mut seen, id(n)));
        }
        assert!(!mark(&mut seen, id(0)), "all of them are remembered");
        assert_eq!(seen.ids.len(), SEEN_IDS);
        assert!(mark(&mut seen, id(SEEN_IDS)));
        assert!(seen.ids.len() == SEEN_IDS && seen.consistent());
        assert!(!mark(&mut seen, id(1)));
        assert!(!contains(&seen, &id(0)), "the oldest made room");
        assert!(mark(&mut seen, id(0)));
    }

    #[test]
    fn kept_as_a_list_of_ids() {
        let mut seen = Seen::default();
        mark(&mut seen, id(7));
        mark(&mut seen, id(3));
        let bytes = postcard::to_allocvec(&seen).unwrap();
        let ids = VecDeque::from([id(7), id(3)]);
        assert_eq!(bytes, postcard::to_allocvec(&ids).unwrap());
        let back: Seen = postcard::from_bytes(&bytes).unwrap();
        assert!(contains(&back, &id(7)) && contains(&back, &id(3)));
        assert!(!contains(&back, &id(4)));
    }
}
