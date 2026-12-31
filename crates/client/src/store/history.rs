//! What grows with the messages and with the people, saved apart from the rest
//! of the state: the messages of each conversation, the ids of those already
//! taken, and the sessions once there are many.
//!
//! The state changes with every message (ratchets, queues), the messages of a
//! conversation only with its own, and mostly the last ones. Each conversation
//! is therefore cut into pages of at most [`PAGE`] messages, each sealed on
//! its own, and a save writes only the pages that changed. The ids are in
//! pages of [`IDS`], and the sessions on shelves, by peer: a message to a large
//! group changes none of them. The state lists the pages it goes with. A page is never overwritten: a change makes a new one,
//! and the old one goes once a state without it is saved. Whatever stops a
//! save, the state on disk finds its pages.

use super::State;
use super::formats::{Format, ReadPage};
use crate::api::{ConvId, MessageView, MsgId};
use crate::seen::{self, Seen};
use anyhow::{Context, Result, anyhow};
use hearth_crypto::prims::{Aead, random};
use hearth_crypto::session::SessionStore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::{Deref, Range};
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

/// How many messages a page holds at most.
pub(super) const PAGE: usize = 128;

/// The messages of a conversation, oldest first.
#[derive(Clone, Default)]
pub struct History {
    messages: VecDeque<MessageView>,
    /// How they are cut into pages, in the same order; none is empty.
    cuts: VecDeque<Cut>,
}

#[derive(Clone)]
struct Cut {
    len: usize,
    /// Another one after each change, never used twice in this process: the
    /// same version means the same messages.
    version: u64,
}

impl Cut {
    fn new(len: usize) -> Self {
        let version = new_version();
        Self { len, version }
    }
}

fn new_version() -> u64 {
    // 0 is that of a page not opened
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Only what is changed through these is saved again, with the rest of its
/// page.
impl History {
    pub fn push_back(&mut self, m: MessageView) {
        self.messages.push_back(m);
        match self.cuts.back_mut().filter(|c| c.len < PAGE) {
            Some(last) => *last = Cut::new(last.len + 1),
            None => self.cuts.push_back(Cut::new(1)),
        }
    }

    pub fn pop_front(&mut self) -> Option<MessageView> {
        self.remove(0)
    }

    pub fn remove(&mut self, at: usize) -> Option<MessageView> {
        let cut = self.cut_of(at)?;
        match self.cuts[cut].len {
            1 => drop(self.cuts.remove(cut)),
            n => self.cuts[cut] = Cut::new(n - 1),
        }
        self.messages.remove(at)
    }

    pub fn get_mut(&mut self, at: usize) -> Option<&mut MessageView> {
        let cut = self.cut_of(at)?;
        self.cuts[cut].version = new_version();
        self.messages.get_mut(at)
    }

    /// Which page has the message `at`.
    fn cut_of(&self, at: usize) -> Option<usize> {
        let mut end = 0;
        self.cuts.iter().position(|c| {
            end += c.len;
            at < end
        })
    }

    /// Each page's version and messages.
    fn pages(&self) -> impl Iterator<Item = (u64, Range<usize>)> {
        self.cuts.iter().scan(0, |end, c| {
            let start = *end;
            *end += c.len;
            Some((c.version, start..*end))
        })
    }

    /// Adds the messages of a page read, at least one, and gives their version.
    pub(super) fn append(&mut self, page: Vec<MessageView>) -> u64 {
        let cut = Cut::new(page.len());
        let version = cut.version;
        self.cuts.push_back(cut);
        self.messages.extend(page);
        version
    }
}

impl From<VecDeque<MessageView>> for History {
    fn from(messages: VecDeque<MessageView>) -> Self {
        let n = messages.len();
        let cuts = (0..n).step_by(PAGE).map(|at| Cut::new(PAGE.min(n - at)));
        Self {
            cuts: cuts.collect(),
            messages,
        }
    }
}

impl Deref for History {
    type Target = VecDeque<MessageView>;
    fn deref(&self) -> &Self::Target {
        &self.messages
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

/// Where a part of them is saved. Its key and nonce are random and seal this
/// page only: another page cannot take its place, a new passphrase leaves the
/// pages as they are, and a page whose key is gone from the state is
/// unreadable.
#[derive(Clone, Serialize, Deserialize)]
struct Page {
    id: PageId,
    key: [u8; 32],
    nonce: [u8; 12],
}

impl Page {
    /// A new page with `content`, added to `new` once sealed.
    fn seal(content: &impl Serialize, new: &mut Vec<(PageId, Vec<u8>)>) -> Result<Self> {
        let page = Self {
            id: random(),
            key: random(),
            nonce: random(),
        };
        let mut body = postcard::to_allocvec(content)?;
        Aead::new(&page.key).seal(page.nonce, &[], &mut body);
        new.push((page.id, body));
        Ok(page)
    }

    fn open<T: DeserializeOwned>(&self, sealed: &[u8]) -> Result<T> {
        let pt = Aead::new(&self.key)
            .open_to_vec(self.nonce, &[], sealed)
            .map_err(|_| anyhow!("not the page the state lists"))?;
        postcard::from_bytes(&Zeroizing::new(pt)).context("decode a page")
    }
}

/// A page of messages.
#[derive(Clone, Serialize, Deserialize)]
struct Messages {
    page: Page,
    /// That of its [`Cut`].
    #[serde(skip)]
    version: u64,
}

/// How many ids a page holds at most.
pub(super) const IDS: usize = 512;

/// A page of ids. They are never the same twice, and leave in the order they
/// came: the first one tells which they are.
#[derive(Clone, Serialize, Deserialize)]
struct Ids {
    page: Page,
    #[serde(skip)]
    first: Option<MsgId>,
    #[serde(skip)]
    len: usize,
}

/// Peers whose sessions stay in the state, at most: a page for each of so few
/// would only make a save longer.
pub(super) const PEERS: usize = 64;

/// A page of sessions.
#[derive(Clone, Serialize, Deserialize)]
struct Sessions {
    page: Page,
    /// That of its shelf.
    #[serde(skip)]
    version: u64,
}

/// All the pages that go with a state, the oldest content first.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pages {
    messages: HashMap<ConvId, Vec<Messages>>,
    seen: Vec<Ids>,
    /// How many ids they hold, without those of the first page that have gone.
    seen_len: usize,
    /// None if they are in the state.
    sessions: Vec<Sessions>,
}

impl Pages {
    pub fn ids(&self) -> impl Iterator<Item = &PageId> {
        let messages = self.messages.values().flatten().map(|m| &m.page.id);
        let sessions = self.sessions.iter().map(|s| &s.page.id);
        let seen = self.seen.iter().map(|i| &i.page.id);
        messages.chain(seen).chain(sessions)
    }

    pub fn is_empty(&self) -> bool {
        self.ids().next().is_none()
    }

    #[cfg(test)]
    pub fn first_of(&self, conv: &ConvId) -> &PageId {
        &self.messages[conv][0].page.id
    }

    /// Puts in `st` what they hold, as `read` finds them. A page that is gone
    /// or damaged costs what it held, not the others.
    pub fn open<F: Format>(&mut self, st: &mut F, read: ReadPage) -> Result<()> {
        for (conv, pages) in &mut self.messages {
            for m in pages {
                match m.page.open::<Vec<_>>(&read(&m.page.id)?) {
                    Ok(messages) => m.version = st.add_page(*conv, messages),
                    Err(e) => tracing::error!("some messages of a conversation are lost: {e:#}"),
                }
            }
        }
        let mut ids = VecDeque::with_capacity(self.seen_len);
        for i in &mut self.seen {
            match i.page.open::<Vec<_>>(&read(&i.page.id)?) {
                Ok(some) => {
                    (i.first, i.len) = (F::first_id(&some), some.len());
                    ids.extend(some);
                }
                Err(e) => tracing::error!("the ids of some messages are lost: {e:#}"),
            }
        }
        ids.drain(..ids.len().saturating_sub(self.seen_len));
        if !ids.is_empty() {
            st.set_seen(ids);
        }
        for s in &mut self.sessions {
            match s.page.open(&read(&s.page.id)?) {
                Ok(shelf) => s.version = st.add_sessions(shelf),
                Err(e) => tracing::error!("the sessions with some people are lost: {e:#}"),
            }
        }
        Ok(())
    }

    /// Those of `history`: the ones saved, and `new` ones for what changed.
    fn messages(
        &self,
        history: &HashMap<ConvId, History>,
        new: &mut Vec<(PageId, Vec<u8>)>,
    ) -> Result<HashMap<ConvId, Vec<Messages>>> {
        let mut all = HashMap::with_capacity(history.len());
        for (conv, h) in history.iter().filter(|(_, h)| !h.is_empty()) {
            let saved = self.messages.get(conv).map_or(&[][..], Vec::as_slice);
            let mut pages = Vec::with_capacity(h.cuts.len());
            for (version, range) in h.pages() {
                pages.push(match saved.iter().find(|m| m.version == version) {
                    Some(m) => m.clone(),
                    None => {
                        let messages: Vec<_> = h.range(range).collect();
                        let page = Page::seal(&messages, new)?;
                        Messages { page, version }
                    }
                });
            }
            all.insert(*conv, pages);
        }
        Ok(all)
    }

    /// The same for the sessions, by shelf.
    fn sessions(
        &self,
        sessions: &SessionStore,
        new: &mut Vec<(PageId, Vec<u8>)>,
    ) -> Result<Vec<Sessions>> {
        if sessions.len() <= PEERS {
            return Ok(Vec::new());
        }
        let page = |(shelf, version)| match self.sessions.iter().find(|s| s.version == version) {
            Some(s) => Ok(s.clone()),
            None => Ok(Sessions {
                page: Page::seal(&sessions.shelf(shelf), new)?,
                version,
            }),
        };
        sessions.shelves().map(page).collect()
    }

    /// The same for the ids: mostly, some are added to the last page.
    fn seen(&self, seen: &Seen, new: &mut Vec<(PageId, Vec<u8>)>) -> Result<Vec<Ids>> {
        let ids = seen.ids();
        let mut all = Vec::with_capacity(ids.len() / IDS + 2);
        // where the pages saved end
        let mut end = 0;
        let there = |i: &Ids| i.first.is_some_and(|id| seen::contains(seen, &id));
        if let Some(n) = self.seen.iter().position(there)
            && let Some(at) = ids.iter().position(|id| Some(*id) == self.seen[n].first)
        {
            if at > 0 && n > 0 {
                // some of its ids are still there
                all.push(self.seen[n - 1].clone());
            }
            if at == 0 || n > 0 {
                end = at;
                for i in &self.seen[n..] {
                    let last = end + i.len == ids.len();
                    let follows = ids.get(end).is_some_and(|id| Some(*id) == i.first);
                    if !follows || i.len < IDS && !last {
                        break;
                    }
                    end += i.len;
                    all.push(i.clone());
                }
            }
        }
        let new_ids: Vec<_> = ids.range(end..).collect();
        for some in new_ids.chunks(IDS) {
            all.push(Ids {
                page: Page::seal(&some, new)?,
                first: Some(*some[0]),
                len: some.len(),
            });
        }
        Ok(all)
    }
}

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
    /// From the pages that go with the last state saved to the present one.
    pub fn since(saved: &Pages, st: &State) -> Result<Self> {
        let mut new = Vec::new();
        let pages = Pages {
            messages: saved.messages(&st.history, &mut new)?,
            seen: saved.seen(&st.seen, &mut new)?,
            seen_len: st.seen.ids().len(),
            sessions: saved.sessions(&st.sessions, &mut new)?,
        };
        let kept: HashSet<_> = pages.ids().collect();
        let old = saved.ids().filter(|id| !kept.contains(id)).copied();
        let old = old.collect();
        Ok(Self { pages, new, old })
    }
}

/// `st` without what the pages hold but with their list, as saved.
pub fn encode(pages: &Pages, st: &mut State) -> Result<Vec<u8>> {
    let (history, seen) = (
        std::mem::take(&mut st.history),
        std::mem::take(&mut st.seen),
    );
    let apart = !pages.sessions.is_empty();
    let sessions = apart.then(|| std::mem::take(&mut st.sessions));
    let encoded = postcard::to_allocvec(&(pages, &*st));
    (st.history, st.seen) = (history, seen);
    if let Some(sessions) = sessions {
        st.sessions = sessions;
    }
    Ok(encoded?)
}
