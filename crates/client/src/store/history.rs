//! The messages of each conversation, saved apart from the rest of the state.
//!
//! The state changes with every message (ratchets, queues), the messages of a
//! conversation only with its own. Each conversation is therefore sealed in a
//! page of its own, and a save writes only the pages that changed. The state
//! lists the pages it goes with. A page is never overwritten: a change makes a
//! new one, and the old one goes once a state without it is saved. Whatever
//! stops a save, the state on disk finds its pages.

use super::State;
use crate::api::{ConvId, MessageView};
use anyhow::{Context, Result, anyhow};
use hearth_crypto::prims::{Aead, random};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

/// The messages of a conversation, oldest first.
#[derive(Clone)]
pub struct History {
    messages: VecDeque<MessageView>,
    /// Another one after each change, never used twice in this process: the
    /// same version means the same messages.
    version: u64,
}

fn new_version() -> u64 {
    // 0 is that of a page not opened
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl From<VecDeque<MessageView>> for History {
    fn from(messages: VecDeque<MessageView>) -> Self {
        Self {
            messages,
            version: new_version(),
        }
    }
}

impl Default for History {
    fn default() -> Self {
        VecDeque::new().into()
    }
}

impl Deref for History {
    type Target = VecDeque<MessageView>;
    fn deref(&self) -> &Self::Target {
        &self.messages
    }
}

impl DerefMut for History {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.version = new_version();
        &mut self.messages
    }
}

impl<'a> IntoIterator for &'a History {
    type Item = &'a MessageView;
    type IntoIter = std::collections::vec_deque::Iter<'a, MessageView>;
    fn into_iter(self) -> Self::IntoIter {
        self.messages.iter()
    }
}

impl IntoIterator for History {
    type Item = MessageView;
    type IntoIter = std::collections::vec_deque::IntoIter<MessageView>;
    fn into_iter(self) -> Self::IntoIter {
        self.messages.into_iter()
    }
}

impl Serialize for History {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.messages.serialize(s)
    }
}

impl<'de> Deserialize<'de> for History {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        VecDeque::deserialize(d).map(Self::from)
    }
}

pub type PageId = [u8; 16];

/// Where the messages of a conversation are saved. Its key and nonce are
/// random and seal this page only: another page cannot take its place, a new
/// passphrase leaves the pages as they are, and a page whose key is gone from
/// the state is unreadable.
#[derive(Clone, Serialize, Deserialize)]
pub struct Page {
    pub id: PageId,
    key: [u8; 32],
    nonce: [u8; 12],
    #[serde(skip)]
    version: u64,
}

impl Page {
    /// A new page with these messages, and its content sealed.
    fn seal(h: &History) -> Result<(Self, Vec<u8>)> {
        let page = Self {
            id: random(),
            key: random(),
            nonce: random(),
            version: h.version,
        };
        let mut body = postcard::to_allocvec(h)?;
        Aead::new(&page.key).seal(page.nonce, &[], &mut body);
        Ok((page, body))
    }

    pub fn open(&mut self, sealed: &[u8]) -> Result<History> {
        let pt = Aead::new(&self.key)
            .open_to_vec(self.nonce, &[], sealed)
            .map_err(|_| anyhow!("not the page the state lists"))?;
        let h: History = postcard::from_bytes(&Zeroizing::new(pt)).context("decode messages")?;
        self.version = h.version;
        Ok(h)
    }
}

pub type Pages = HashMap<ConvId, Page>;

/// What one save writes besides the state.
pub struct Changes {
    /// All the pages that go with the state.
    pub pages: Pages,
    /// Those to write before it.
    pub new: Vec<(PageId, Vec<u8>)>,
    /// Those to delete once it is written.
    pub old: Vec<PageId>,
}

impl Changes {
    /// From the pages that go with the last state saved to the present
    /// messages.
    pub fn since(saved: &Pages, history: &HashMap<ConvId, History>) -> Result<Self> {
        let mut pages = Pages::with_capacity(history.len());
        let mut new = Vec::new();
        for (conv, h) in history {
            let page = match saved.get(conv).filter(|p| p.version == h.version) {
                Some(p) => p.clone(),
                None => {
                    let (page, body) = Page::seal(h)?;
                    new.push((page.id, body));
                    page
                }
            };
            pages.insert(*conv, page);
        }
        let kept = |conv, p: &Page| pages.get(conv).is_some_and(|q| q.id == p.id);
        let gone = saved.iter().filter(|(conv, p)| !kept(*conv, p));
        let old = gone.map(|(_, p)| p.id).collect();
        Ok(Self { pages, new, old })
    }
}

/// `st` without its messages but with the list of their pages, as saved.
pub fn encode(pages: &Pages, st: &mut State) -> Result<Vec<u8>> {
    let history = std::mem::take(&mut st.history);
    let encoded = postcard::to_allocvec(&(pages, &*st));
    st.history = history;
    Ok(encoded?)
}
