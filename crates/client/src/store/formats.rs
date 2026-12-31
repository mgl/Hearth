//! The formats of profiles and backups. Each one that Hearth ever wrote from
//! version 15 on opens for good, and the next save writes that of today.
//! Those before are refused as those of another version.
//!
//! To change what a profile holds, from version `n`:
//!
//! 1. Keep the types as they were in `formats/v<n>.rs`: [`State`], and those
//!    of its types that change. The others are used as they are; whoever
//!    changes one later puts the old one there.
//! 2. Implement [`Format`] for the old `State`, and `From` to make one of
//!    today. It has everything at once: the messages too.
//! 3. Raise [`VERSION`], and add `n => known::<v<n>::State>()` to [`format`].
//! 4. Record the new format: run
//!    `HEARTH_BLESS=1 cargo test -p hearth-client --lib formats`. The tests
//!    then make sure that it opens for good.
//!
//! Variants added at the end of an enum leave what was written readable: skip
//! the first two steps, and have [`format`] say `n | VERSION`.

use super::State;
use super::history::{PageId, Pages};
use crate::api::{ConvId, MessageView, MsgId};
use anyhow::Result;
use hearth_crypto::session::Shelf;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;

/// The version of the format written, to raise with every change of what
/// [`State`] or its pages hold.
pub const VERSION: u8 = 15;

/// A state as one version saved it.
pub trait Format: DeserializeOwned + Into<State> {
    /// What its pages hold.
    type Message: DeserializeOwned;
    type Id: DeserializeOwned;
    type Sessions: DeserializeOwned;

    /// Takes the next messages of `conv`, a page of them. The version of that
    /// page if it can stay as it is; 0 has the next save write it again.
    fn add_page(&mut self, conv: ConvId, messages: Vec<Self::Message>) -> u64;

    /// Takes the ids of the messages already received.
    fn set_seen(&mut self, ids: VecDeque<Self::Id>);

    /// Takes back some sessions. The version of their page if it can stay as it
    /// is, as for the messages.
    fn add_sessions(&mut self, sessions: Self::Sessions) -> u64;

    /// What tells a page of ids that can stay as it is: its first one.
    fn first_id(_page: &[Self::Id]) -> Option<MsgId> {
        None
    }
}

impl Format for State {
    type Message = MessageView;
    type Id = MsgId;
    type Sessions = Shelf;

    fn add_page(&mut self, conv: ConvId, messages: Vec<MessageView>) -> u64 {
        match messages.is_empty() {
            true => 0,
            false => self.history.entry(conv).or_default().append(messages),
        }
    }

    fn set_seen(&mut self, ids: VecDeque<MsgId>) {
        self.seen = ids.into();
    }

    fn add_sessions(&mut self, sessions: Shelf) -> u64 {
        self.sessions.put(sessions)
    }

    fn first_id(page: &[MsgId]) -> Option<MsgId> {
        page.first().copied()
    }
}

/// Finds a page of messages.
pub type ReadPage<'a> = &'a mut dyn FnMut(&PageId) -> Result<Vec<u8>>;

/// Makes a state of today of an encoded one and its pages.
pub type Reader = fn(&[u8], &mut Pages, ReadPage) -> Result<State>;

/// What to do with one version.
pub struct Known {
    pub read: Reader,
    /// What its types look like.
    #[cfg(test)]
    pub shape: fn() -> String,
}

/// This version, if it can be read.
pub fn format(version: u8) -> Option<Known> {
    Some(match version {
        VERSION => known::<State>(),
        #[cfg(test)]
        super::tests::formats::OLD => known::<super::tests::formats::Old>(),
        _ => return None,
    })
}

fn known<F: Format>() -> Known {
    Known {
        read: read::<F>,
        #[cfg(test)]
        shape: super::tests::shape::of::<(Pages, F, F::Message, F::Id, F::Sessions)>,
    }
}

fn read<F: Format>(state: &[u8], pages: &mut Pages, page: ReadPage) -> Result<State> {
    // it is as it was written, since it decrypts: what changed is the
    // format, even if its version was left as it was
    let mut st: F = postcard::from_bytes(state).map_err(|e| {
        tracing::warn!("could not decode the state: {e}");
        super::OtherVersion
    })?;
    pages.open(&mut st, page)?;
    Ok(st.into())
}
