//! The first messages already taken, so that none is taken twice.
//!
//! Proved in Lean, from this code: see `formal/README.md`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

/// How many are remembered for each signed prekey.
pub(crate) const TAKEN_PER_SPK: usize = 4096;

/// The ephemeral keys of the first messages taken under each signed prekey,
/// by its id; the oldest makes room.
///
/// Without a one-time prekey, nothing else in a first message is used up: a
/// relay that replays one after its session made way for newer ones would open
/// that session again.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Taken {
    by_spk: BTreeMap<u32, VecDeque<[u8; 32]>>,
}

/// Whether the first message with `ephemeral` was taken under `spk`.
pub(crate) fn contains(memory: &Taken, spk: u32, ephemeral: &[u8; 32]) -> bool {
    match memory.by_spk.get(&spk) {
        Some(keys) => keys.contains(ephemeral),
        None => false,
    }
}

/// Remembers it.
pub(crate) fn add(memory: &mut Taken, spk: u32, ephemeral: [u8; 32]) {
    let mut keys = memory.by_spk.remove(&spk).unwrap_or_default();
    keys.push_back(ephemeral);
    if keys.len() > TAKEN_PER_SPK {
        keys.pop_front();
    }
    memory.by_spk.insert(spk, keys);
}

/// `spk` is gone, and opens no first message any more.
pub(crate) fn forget(memory: &mut Taken, spk: u32) {
    memory.by_spk.remove(&spk);
}
