//! Who is typing.
//!
//! It is told as a signal ([`Word::Typing`]), which the relay hands over or
//! drops, with the keys that tell who is online (`status.rs`). It works both
//! ways: those who do not tell are not told either. Strangers whose request
//! we have not accepted are never told.

use super::*;

/// How often it is said again while it goes on.
const AGAIN: Duration = Duration::from_secs(4);
/// The same when some had no key to read it with: they have it by then.
const SOON: Duration = Duration::from_secs(1);
/// How long someone is shown after they last said so: one word may be late.
const LASTS: Duration = Duration::from_secs(9);
/// A word from longer ago was held back.
const FRESH_MS: u64 = 60_000;
/// Devices told at each tick.
const AT_ONCE: usize = 4;

/// A conversation, and its channel.
type Place = (ConvId, Option<String>);

#[derive(Default)]
pub(super) struct Typing {
    /// Where we last said that we type, and when to say it again.
    said: Option<(Place, Instant)>,
    /// The devices to tell of it.
    due: BTreeSet<IdentityKey>,
    word: Option<Word>,
    /// Who types where, and until when.
    heard: Vec<(Place, IdentityKey, Instant)>,
    /// The time in the last word of each device.
    last: HashMap<IdentityKey, u64>,
}

impl Typing {
    /// Whether some are to be told, or will soon no longer be typing.
    pub(super) fn is_busy(&self) -> bool {
        !self.due.is_empty() || !self.heard.is_empty()
    }
}

impl Engine {
    pub(super) fn set_typing(&mut self, on: bool) {
        if on != self.st.typing {
            self.st.typing = on;
            self.dirty = true;
            let was = std::mem::take(&mut self.typing);
            for (place, ..) in was.heard {
                self.emit_typing(place);
            }
        }
        self.emit(Event::SharesTyping(on));
    }

    /// Those who may know that we are typing there, and we that they are.
    fn typing_with(&self, conv: &ConvId) -> Vec<IdentityKey> {
        if !self.st.typing {
            return Vec::new();
        }
        let mut people = match conv {
            ConvId::Direct(p) if self.st.trusts(p) => vec![*p],
            ConvId::Direct(_) => Vec::new(),
            ConvId::Group(g) => {
                let group = self.st.groups.get(g).filter(|g| g.accepted);
                let group = group.filter(|g| g.state.members.len() <= TYPING_MEMBERS);
                group.map_or_else(Vec::new, |g| g.state.members.clone())
            }
        };
        people.retain(|p| *p != self.me() && !self.st.blocked.contains_key(p));
        people
    }

    /// Whether `by` may write there, and `who` read it.
    fn may_see_typing(&self, who: &IdentityKey, by: &IdentityKey, place: &Place) -> bool {
        let (ConvId::Group(g), Some(channel)) = place else {
            return true;
        };
        let state = self.st.groups.get(g).map(|g| &g.state);
        state.is_some_and(|s| s.writes(by, channel) && s.reads(who, channel))
    }

    /// The user types there.
    pub(super) fn type_in(&mut self, conv: ConvId, channel: Option<String>) {
        let now = Instant::now();
        let place = (conv, channel);
        let again = |(p, at): &(Place, Instant)| *p != place || now >= *at;
        if !self.typing.said.as_ref().is_none_or(again) {
            return;
        }
        let me = self.me();
        let mut people = self.typing_with(&conv);
        people.retain(|p| self.may_see_typing(p, &me, &place));
        if people.is_empty() || !self.connected || !self.anon_connected {
            return;
        }
        let devices = people.iter().flat_map(|p| self.devices_of(p)).copied();
        let due = devices.collect();
        let tag = |g| (g, channel_tag(place.1.as_deref().unwrap_or_default()));
        self.typing.word = Some(Word::Typing {
            at: now_millis(),
            place: match conv {
                ConvId::Direct(_) => None,
                ConvId::Group(g) => Some(tag(g)),
            },
        });
        self.typing.said = Some((place, now + AGAIN));
        self.typing.due = due;
    }

    /// Tell some of those who are to be, and forget who stopped.
    pub(super) fn typing_goes_on(&mut self, now: Instant) {
        for _ in 0..AT_ONCE {
            let Some(d) = self.typing.due.pop_first() else {
                break;
            };
            if let Some(word) = self.typing.word.clone()
                && !self.say(d, &word)
                && let Some((_, at)) = &mut self.typing.said
            {
                *at = now + SOON;
            }
        }
        self.typing_stops(|_, _, until| until <= now);
    }

    fn typing_stops(&mut self, who: impl Fn(&Place, IdentityKey, Instant) -> bool) {
        let heard = &mut self.typing.heard;
        let gone: Vec<_> = heard.extract_if(.., |(p, id, t)| who(p, *id, *t)).collect();
        for (place, ..) in gone {
            self.emit_typing(place);
        }
    }

    /// `from` wrote there: they are done with it.
    pub(super) fn typed(&mut self, from: IdentityKey, conv: ConvId, channel: Option<&String>) {
        self.typing_stops(|(c, ch), id, _| id == from && *c == conv && ch.as_ref() == channel);
        // nor are we told to be, by a word on its way
        if from == self.me() {
            self.typing.due.clear();
            self.typing.said = None;
        }
    }

    /// `device`, of `from`, says that they type.
    pub(super) fn peer_types(
        &mut self,
        from: IdentityKey,
        device: IdentityKey,
        at: u64,
        place: Option<(GroupId, [u8; 8])>,
    ) {
        let place = match place {
            None => (ConvId::Direct(from), None),
            Some((g, tag)) => {
                let channels = self.st.groups.get(&g).map(|g| &g.state.channels);
                let mut channels = channels.into_iter().flatten();
                let Some(channel) = channels.find(|c| channel_tag(&c.name) == tag) else {
                    return;
                };
                (ConvId::Group(g), Some(channel.name.clone()))
            }
        };
        let last = self.typing.last.get(&device).copied().unwrap_or(0);
        // the relay may hold back what it carries, or send it again
        let fresh = at > last && at.abs_diff(now_millis()) < FRESH_MS;
        let shown = self.typing_with(&place.0).contains(&from)
            && self.may_see_typing(&self.me(), &from, &place);
        if !fresh || !shown {
            return;
        }
        self.typing.last.insert(device, at);
        let until = Instant::now() + LASTS;
        let there = |(p, id, _): &&mut (Place, IdentityKey, Instant)| *id == from && *p == place;
        match self.typing.heard.iter_mut().find(there) {
            Some((.., t)) => *t = until,
            None => {
                self.typing.heard.push((place.clone(), from, until));
                self.emit_typing(place);
            }
        }
    }

    fn emit_typing(&self, (conv, channel): Place) {
        let there = |(p, ..): &&(Place, IdentityKey, Instant)| p.0 == conv && p.1 == channel;
        let who = self.typing.heard.iter().filter(there).map(|(_, id, _)| *id);
        let who = who.collect();
        self.emit(Event::Typing { conv, channel, who });
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;
    use crate::content::Message;
    use hearth_crypto::seal::SharedSeal;

    const G: GroupId = [7; 16];
    const KEY: [u8; 32] = [5; 32];

    fn bench(what: &str) -> Bench {
        let mut b = Bench::new(what);
        b.e.connected = true;
        b.knows(*PEER);
        b.e.ensure_contact(*PEER, true);
        let key = SharedSeal::status(&KEY);
        b.e.st
            .status_given
            .insert(*PEER, (key.clone(), now_millis()));
        b.e.st.status_keys.insert(*PEER, key);
        b.e.command(Command::SetTyping(true));
        b.seen_typing();
        b
    }

    impl Bench {
        /// In a group of `members`.
        fn is_in_group_of(&mut self, members: usize) {
            let mut all = vec![self.e.me(), *PEER];
            all.resize_with(members, random);
            let mut state = GroupState::new("Club".into(), *PEER, all);
            state.id = G;
            state.channels.push("plans".into());
            self.e.st.groups.insert(G, Group::new(state, *PEER, true));
        }

        fn types(&mut self, conv: ConvId, channel: Option<&str>) -> Vec<Word> {
            let channel = channel.map(str::to_string);
            self.e.command(Command::Typing { conv, channel });
            self.words()
        }

        /// What was said since, as the peer reads it.
        fn words(&mut self) -> Vec<Word> {
            self.e.typing_goes_on(Instant::now());
            let sent = std::iter::from_fn(|| self.anon_out.try_recv().ok());
            let sent = sent.filter_map(|m| match m {
                ClientMsg::Signal { payload, .. } => Some(payload),
                _ => None,
            });
            let read = |p: Vec<u8>| SharedSeal::status(&KEY).open(&p).unwrap();
            sent.map(|p| postcard::take_from_bytes(&read(p)).unwrap().0)
                .collect()
        }

        fn hears_typing(&mut self, at: u64, place: Option<(GroupId, [u8; 8])>) {
            let word = postcard::to_allocvec(&Word::Typing { at, place }).unwrap();
            self.e.signaled(&SharedSeal::status(&KEY).seal(&word));
        }

        /// How many are said to be typing, each time it changed.
        fn seen_typing(&mut self) -> Vec<(ConvId, Option<String>, usize)> {
            let events = std::iter::from_fn(|| self.events.try_recv().ok());
            let typing = events.filter_map(|e| match e {
                Event::Typing { conv, channel, who } => Some((conv, channel, who.len())),
                _ => None,
            });
            typing.collect()
        }
    }

    #[tokio::test]
    async fn a_contact_sees_that_we_type_and_we_that_they_do() {
        let mut b = bench("typing");
        let said = b.types(*DIRECT, None);
        assert!(matches!(said[..], [Word::Typing { place: None, .. }]));
        assert!(b.types(*DIRECT, None).is_empty(), "not at each key");
        b.e.typing.said.as_mut().unwrap().1 = Instant::now();
        assert_eq!(b.types(*DIRECT, None).len(), 1);

        let now = now_millis();
        b.hears_typing(now, None);
        assert_eq!(b.seen_typing(), [(*DIRECT, None, 1)]);
        assert!(b.e.typing.is_busy(), "until it is over");
        b.hears_typing(now, None);
        b.hears_typing(now + 1, None);
        assert_eq!(b.seen_typing(), []);
        b.e.typing_goes_on(Instant::now() + LASTS / 2);
        assert_eq!(b.seen_typing(), []);
        b.e.typing_goes_on(Instant::now() + LASTS);
        assert_eq!(b.seen_typing(), [(*DIRECT, None, 0)]);
        assert!(!b.e.typing.is_busy());
        b.hears_typing(now + 1, None);
        b.hears_typing(now - 2 * FRESH_MS, None);
        assert_eq!(b.seen_typing(), [], "said again by the relay, or late");

        // their message ends it
        b.hears_typing(now + 2, None);
        let m = Message::text(random(), 1, "hi".into());
        b.e.direct(*PEER, 1, DirectContent::Message(m));
        assert_eq!(b.seen_typing(), [(*DIRECT, None, 1), (*DIRECT, None, 0)]);
    }

    #[tokio::test]
    async fn what_we_send_ends_what_we_say() {
        let mut b = bench("typing-sent");
        assert_eq!(b.types(*DIRECT, None).len(), 1);
        b.e.command(Command::SendText {
            conv: *DIRECT,
            channel: None,
            body: "hi".into(),
            reply: None,
        });
        assert_eq!(b.types(*DIRECT, None).len(), 1, "of the next one");
    }

    #[tokio::test]
    async fn only_those_who_tell_are_told() {
        let mut b = bench("typing-off");
        b.hears_typing(now_millis(), None);
        b.seen_typing();
        b.e.command(Command::SetTyping(false));
        assert_eq!(b.seen_typing(), [(*DIRECT, None, 0)]);
        assert!(b.types(*DIRECT, None).is_empty());
        b.hears_typing(now_millis() + 1, None);
        assert_eq!(b.seen_typing(), []);
        b.e.command(Command::SetTyping(true));
        assert!(b.e.snapshot().typing);
        // a stranger
        b.e.st.contacts.get_mut(&*PEER).unwrap().accepted = false;
        assert!(b.types(*DIRECT, None).is_empty());
        b.hears_typing(now_millis() + 2, None);
        assert_eq!(b.seen_typing(), []);
        b.e.st.contacts.get_mut(&*PEER).unwrap().accepted = true;
        b.e.connected = false;
        assert!(b.types(*DIRECT, None).is_empty());
    }

    #[tokio::test]
    async fn a_group_says_in_which_channel() {
        let mut b = bench("typing-group");
        let conv = ConvId::Group(G);
        b.is_in_group_of(TYPING_MEMBERS + 1);
        assert!(b.types(conv, Some("plans")).is_empty(), "too many");
        b.is_in_group_of(TYPING_MEMBERS);
        let tag = channel_tag("plans");
        let said = b.types(conv, Some("plans"));
        assert!(matches!(said[..], [Word::Typing { place: Some((G, t)), .. }] if t == tag));
        // another channel is another word, though soon after
        assert_eq!(b.types(conv, Some("general")).len(), 1);
        let now = now_millis();
        b.hears_typing(now, Some((G, tag)));
        assert_eq!(b.seen_typing(), [(conv, Some("plans".into()), 1)]);
        b.hears_typing(now + 1, Some((G, [0; 8])));
        b.hears_typing(now + 2, Some(([8; 16], tag)));
        assert_eq!(b.seen_typing(), []);
        // each place for itself
        b.hears_typing(now + 3, None);
        b.hears_typing(now + 4, Some((G, channel_tag("general"))));
        let general = (conv, Some("general".into()), 1);
        assert_eq!(b.seen_typing(), [(*DIRECT, None, 1), general]);
        b.e.typed(*PEER, conv, Some(&"plans".into()));
        assert_eq!(b.seen_typing(), [(conv, Some("plans".into()), 0)]);
        b.e.st.blocked.insert(*PEER, "Eve".into());
        b.hears_typing(now + 5, Some((G, channel_tag("general"))));
        assert_eq!(b.seen_typing(), []);
        assert!(b.types(conv, Some("plans")).is_empty());
    }

    #[tokio::test]
    async fn typing_shows_to_readers_of_the_channel_from_those_who_write_there() {
        let mut b = bench("typing-rights");
        let conv = ConvId::Group(G);
        b.is_in_group_of(3);
        let me = b.e.me();
        let tag = channel_tag("plans");
        let mut at = now_millis();
        // who is an administrator, who may read and who may write there
        let nobody = || Access::Only(Default::default());
        let mut tries = |admin: IdentityKey, read: Access, write: Access| {
            let state = &mut b.e.st.groups.get_mut(&G).unwrap().state;
            state.admins = GroupState::new("Club".into(), admin, vec![]).admins;
            let plans = state.channels.iter_mut().find(|c| c.name == "plans");
            let plans = plans.unwrap();
            (plans.read, plans.write) = (read, write);
            b.e.typing = Typing::default();
            b.seen_typing();
            let told = b.types(conv, Some("plans")).len();
            at += 1;
            b.hears_typing(at, Some((G, tag)));
            (told, b.seen_typing().len())
        };
        assert_eq!(tries(me, Access::Everyone, Access::Everyone), (1, 1));
        assert_eq!(tries(me, Access::Everyone, nobody()), (1, 0));
        assert_eq!(tries(*PEER, Access::Everyone, nobody()), (0, 1));
        assert_eq!(tries(me, nobody(), nobody()), (0, 0));
        assert_eq!(tries(*PEER, nobody(), nobody()), (0, 0));
    }

    #[test]
    fn all_words_are_as_long() {
        let place = Some((G, [255; 8]));
        let typing = Word::Typing {
            at: u64::MAX,
            place,
        };
        let beat = Word::Beat(Beat {
            at: 1,
            presence: Presence::Busy,
            ask: true,
        });
        let [a, b] = [typing, beat].map(|w| {
            let plain = super::super::status::sealable(&w);
            assert_eq!(postcard::take_from_bytes::<Word>(&plain).unwrap().0, w);
            plain.len()
        });
        assert_eq!(a, b);
    }

    #[tokio::test]
    async fn who_has_no_key_gets_one_first() {
        let mut b = bench("typing-key");
        b.e.st.status_given.clear();
        let before = Instant::now();
        assert!(b.types(*DIRECT, None).is_empty());
        let again = b.e.typing.said.as_ref().unwrap().1;
        let soon = before + SOON..=Instant::now() + SOON;
        assert!(soon.contains(&again), "it did not hear this one");
        let given = b.e.st.pending_plain[&*PEER].back().unwrap();
        let DirectContent::Presence { beat, .. } = &given.content else {
            panic!("{:?}", given.content);
        };
        assert_eq!(beat.presence, Presence::Offline, "it tells nothing else");
        assert!(b.e.st.status_given.contains_key(&*PEER));
    }
}
