//! The administrators of a group: which one overrules which, and which of two
//! lists of them replaces the other ([`crate::content::GroupState`]).
//!
//! Proved in Lean, from this code: see `formal/README.md`.

use hearth_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Someone who is or was an administrator of a group.
///
/// The derived order matters: see [`compare`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Admin {
    pub id: IdentityKey,
    /// How many times they changed the group.
    pub changes: u64,
    /// False once they are an administrator no more. They keep their place,
    /// which they find again if they are named again.
    pub active: bool,
}

/// The place of `id` among the administrators, if they are one.
pub fn rank(list: &[Admin], id: &IdentityKey) -> Option<usize> {
    list.iter().position(|a| a.active && a.id == *id)
}

/// The place of `id`, who is or was an administrator.
fn place(list: &[Admin], id: &IdentityKey) -> Option<usize> {
    list.iter().position(|a| a.id == *id)
}

/// How many times `id` changed the group.
pub fn changes_of(list: &[Admin], id: &IdentityKey) -> u64 {
    match place(list, id) {
        Some(i) => list[i].changes,
        None => 0,
    }
}

/// The last change of `id` is their `n`th.
pub fn count(list: &mut [Admin], id: &IdentityKey, n: u64) {
    if let Some(i) = place(list, id) {
        list[i].changes = n;
    }
}

/// The first administrator in whom the lists differ decides.
pub fn compare(a: &[Admin], b: &[Admin]) -> Ordering {
    a.cmp(b)
}

/// Whether `from`, an administrator in `old`, may have made `new` of it: see
/// [`crate::content::GroupState::respects`].
pub fn respects(new: &[Admin], old: &[Admin], from: &IdentityKey) -> bool {
    let Some(rank) = rank(old, from) else {
        return false;
    };
    for (i, was) in old[..rank].iter().enumerate() {
        match new.get(i) {
            Some(is) if is.id == was.id && is.changes > was.changes => return true,
            Some(is) if is.id == was.id && is.changes == was.changes && is.active >= was.active => {
            }
            _ => return false,
        }
    }
    true
}

/// `who`, if an administrator, is one no more, by a change of their own.
pub fn leave(list: &mut [Admin], who: &IdentityKey) {
    if let Some(i) = rank(list, who) {
        list[i].active = false;
        list[i].changes += 1;
    }
}

/// Whether it changed anything.
pub fn set(list: &mut Vec<Admin>, id: IdentityKey, active: bool) -> bool {
    match place(list, &id) {
        Some(i) => std::mem::replace(&mut list[i].active, active) != active,
        None if active => {
            list.push(Admin {
                id,
                changes: 0,
                active,
            });
            true
        }
        None => false,
    }
}
