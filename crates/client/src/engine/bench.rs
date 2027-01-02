//! An engine on its own, whose two sessions end here: for its tests and for
//! the fuzz target that plays its peers (`fuzz/targets/engine.rs`).

use super::*;
#[cfg(test)]
use std::sync::LazyLock;

/// Someone the tests hear from.
#[cfg(test)]
pub static PEER: LazyLock<IdentityKey> = LazyLock::new(random);
/// The conversation with [`PEER`].
#[cfg(test)]
pub static DIRECT: LazyLock<ConvId> = LazyLock::new(|| ConvId::Direct(*PEER));

/// What a session was asked to send, as its relay takes it: a message that
/// does not name its recipients has those that the relay kept
/// ([`ClientMsg::SendAgain`]).
pub(crate) struct Asked {
    /// As it is sent.
    pub(crate) sent: mpsc::UnboundedReceiver<ClientMsg>,
    lists: Lists,
}

impl Asked {
    fn new(sent: mpsc::UnboundedReceiver<ClientMsg>) -> Self {
        let lists = Lists::default();
        Self { sent, lists }
    }

    fn named(&mut self, m: ClientMsg) -> ClientMsg {
        match m {
            ClientMsg::Send { req, to, payload } => {
                self.lists.keep(req, to.iter().map(Recipient::address));
                ClientMsg::Send { req, to, payload }
            }
            ClientMsg::SendAgain {
                req,
                list,
                tags,
                payload,
            } => {
                let to = self.lists.again(list).expect("a list that the relay has");
                assert_eq!(to.len(), tags.len(), "a tag for each");
                let to = to.iter().zip(tags).map(|(a, tag)| a.with(tag)).collect();
                ClientMsg::Send { req, to, payload }
            }
            m => m,
        }
    }

    pub(crate) fn try_recv(&mut self) -> Result<ClientMsg, mpsc::error::TryRecvError> {
        self.sent.try_recv().map(|m| self.named(m))
    }
}

pub struct Bench {
    pub(crate) e: Engine,
    /// What the signed-in session was asked to send.
    pub(crate) out: mpsc::UnboundedReceiver<ClientMsg>,
    /// What the anonymous session was asked to send.
    pub(crate) anon_out: Asked,
    pub(crate) events: async_channel::Receiver<Event>,
    #[cfg(test)]
    pub(crate) internal: mpsc::UnboundedReceiver<Internal>,
    pub(crate) dir: std::path::PathBuf,
}

impl Bench {
    pub fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("clos-engine-{what}-{}", std::process::id()));
        let (storage, st) = Storage::open(&dir, None, now_millis()).unwrap();
        let id = Arc::new(Identity::from_secret(&st.identity).unwrap());
        let (net, out) = Net::fake();
        let (anon, anon_out) = Net::fake();
        let (net, anon) = (Arc::new(net), Arc::new(anon));
        let media = MediaShared::new(anon.clone());
        let (events_tx, events) = async_channel::unbounded();
        let (internal, _told) = mpsc::unbounded_channel();
        let mut b = Self {
            e: Engine::new(
                st,
                storage,
                id,
                net,
                anon,
                media,
                events_tx,
                internal,
                false,
                Arc::default(),
            ),
            out,
            anon_out: Asked::new(anon_out),
            events,
            #[cfg(test)]
            internal: _told,
            dir,
        };
        // the relay is there unless told otherwise
        b.e.anon_connected = true;
        b
    }

    /// As if the present state was saved: what waited for that is sent.
    #[cfg(test)]
    pub(crate) fn saved(&mut self) {
        let held = std::mem::take(&mut self.e.held);
        self.e.release(held);
    }

    /// Save what changed, and wait for the disk.
    #[cfg(test)]
    pub(crate) async fn flush(&mut self) {
        self.e.flush();
        while self.e.saving.is_some() {
            let i = self.internal.recv().await.unwrap();
            if matches!(i, Internal::Saved(_)) {
                self.e.internal(i);
            }
        }
    }

    /// `content` as it comes to us from `from`, a member of `g` whose key is
    /// `key`.
    #[cfg(any(test, fuzzing))]
    pub fn sealed_by(
        &self,
        key: &mut OwnSenderKey,
        g: GroupId,
        from: IdentityKey,
        content: &[u8],
    ) -> Tagged {
        let message = key.encrypt(g, from, content).unwrap();
        let tag = key.taggers(&message)(&self.e.me()).tag(&self.e.id.public);
        Tagged { message, tag }
    }

    /// We know that `person` has these devices, as of this `version`.
    pub fn has_devices(&mut self, person: IdentityKey, version: u64, keys: &[IdentityKey]) {
        // as serialized: only a signed list gives one otherwise
        let list = encode(&(person, version, keys)).unwrap();
        self.e.learn(decode(&list).unwrap());
    }

    /// `person` has one device, with the same key.
    pub fn knows(&mut self, person: IdentityKey) {
        self.has_devices(person, 1, &[person]);
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(fuzzing)]
impl Bench {
    /// Back to a new profile.
    pub fn reset(&mut self) {
        self.e.leave_call();
        self.e.ringing.clear();
        self.e.statuses = Statuses::default();
        self.e.told.clear();
        self.e.receipts = Receipts::default();
        self.e.held = Held::default();
        self.e.st = State::new(now_millis());
        self.e.id = Arc::new(Identity::from_secret(&self.e.st.identity).unwrap());
        while self.out.try_recv().is_ok() {}
        while self.anon_out.try_recv().is_ok() {}
        while self.events.try_recv().is_ok() {}
    }

    pub fn me(&self) -> IdentityKey {
        self.e.me()
    }

    pub fn command(&mut self, c: Command) {
        self.e.command(c);
    }

    /// `c` arrives now from `from`, decrypted.
    pub fn direct(&mut self, from: IdentityKey, c: DirectContent) {
        self.knows(from);
        match c {
            DirectContent::SenderKey(d) => self.e.sender_key(from, &d),
            c => self.e.direct(from, now_millis(), c),
        }
    }

    /// Another of our devices says so.
    pub fn own(&mut self, own: Own) {
        self.e.own([9; 32], now_millis(), own);
    }

    pub fn group_message(&mut self, m: Tagged) {
        self.e.group_message(m, now_millis());
    }

    /// A group as we know it.
    #[cfg(fuzzing)]
    pub fn state_of(&self, g: &GroupId) -> Option<&GroupState> {
        self.e.st.groups.get(g).map(|gr| &gr.state)
    }

    /// The groups we are in.
    pub fn groups(&self) -> Vec<GroupId> {
        let mut all: Vec<_> = self.e.st.groups.keys().copied().collect();
        all.sort();
        all
    }

    /// What holds whatever the peers sent.
    pub fn check(&self) {
        let (me, st) = (self.me(), &self.e.st);
        for (id, gr) in &st.groups {
            let s = &gr.state;
            assert_eq!(*id, s.id);
            assert!(s.members.contains(&me), "we are in our groups");
            assert!(s.active().next().is_some(), "someone runs them");
            assert!(s.active().all(|a| s.members.contains(a)), "from inside");
            assert!(gr.people.keys().all(|p| s.members.contains(p)));
            let once: BTreeSet<_> = s.members.iter().collect();
            assert_eq!(once.len(), s.members.len(), "each member once");
            assert!(s.members.len() <= MAX_MEMBERS);
            assert!(s.has_open_channel() && !s.rooms.is_empty());
            assert!(s.holders.keys().all(|h| s.members.contains(h)));
            let bots: BTreeSet<_> = s.bots.iter().map(|b| b.id).collect();
            assert_eq!(bots.len(), s.bots.len(), "each bot once");
            assert!(bots.iter().all(|b| s.members.contains(b)));
            assert!(s.active().all(|a| !bots.contains(a)), "no bot runs them");
            assert!(s.banned.iter().all(|b| !s.members.contains(b)));
        }
        for (g, there) in &st.in_voice {
            let members = st.groups.get(g).map(|gr| &gr.state.members);
            assert!(
                there.keys().all(|p| members.is_some_and(|m| m.contains(p))),
                "only members are shown in a voice room"
            );
        }
        for (conv, messages) in &st.history {
            match conv {
                ConvId::Direct(p) => assert!(st.contacts.contains_key(p)),
                ConvId::Group(g) => assert!(st.groups.contains_key(g)),
            }
            for m in messages {
                assert!(m.ts <= now_millis(), "no message from the future");
                assert!(m.body.chars().count() <= MAX_MESSAGE);
                assert!(m.reactions.len() <= MAX_REACTIONS);
                for (_, who) in &m.reactions {
                    let once: BTreeSet<_> = who.iter().collect();
                    assert!(!who.is_empty() && once.len() == who.len());
                }
            }
        }
        let shown: HashSet<_> = st.history.values().flatten().map(|m| m.id).collect();
        assert!(st.files.keys().all(|id| shown.contains(id)), "files kept");
        assert!(st.contacts.keys().all(|c| *c != me));
        assert!(st.blocked.keys().all(|b| !st.contacts.contains_key(b)));
        assert!(st.requests() <= REQUESTS_MAX);
        assert!(st.pending_group.len() <= PENDING_GROUP_MAX);
        assert!(st.seen.consistent());
    }

    /// The profile can be saved and opened again.
    pub fn check_saved(&self) {
        decode::<State>(&encode(&self.e.st).unwrap()).unwrap();
    }
}
