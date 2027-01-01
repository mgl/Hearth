//! Nothing is refused, dropped or held back without a word: to whoever wrote,
//! or to whoever does not get it. A flood of messages must not become one of
//! notices, so the same thing is said once in a while.

use super::*;

/// How long before the same is said again.
const AGAIN_MS: u64 = 10 * 60_000;

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum About {
    /// Someone sends too much in a conversation. All strangers are one: they
    /// cost nothing to make.
    Flood(Option<ConvId>),
    /// Messages of a group came long before what opens them.
    Unopened(GroupId),
    /// Some members of a group had no room for our messages.
    NoRoom(GroupId),
    /// Our mailbox had none for those of others.
    Mailbox,
    /// The relay keeps no more from our network today.
    NetworkFull,
    /// The relay takes no more connections from it.
    Crowded,
    /// A message made the app fail.
    Broken,
}

#[derive(Default)]
pub(super) struct Notices {
    last: HashMap<About, u64>,
    /// Messages of strangers and of others that our mailbox refused, not said
    /// yet.
    refused: (u32, u32),
}

impl Notices {
    /// Whether to say it now.
    fn due(&mut self, about: About, now: u64) -> bool {
        self.last.retain(|_, at| now.saturating_sub(*at) < AGAIN_MS);
        if self.last.contains_key(&about) {
            return false;
        }
        self.last.insert(about, now);
        true
    }
}

impl Engine {
    /// Say `what`, unless it was said a short while ago.
    pub(super) fn notice(&mut self, about: About, what: impl FnOnce(&Self) -> Text) {
        if self.notices.due(about, now_millis()) {
            self.emit(Event::Notice(what(self)));
        }
    }

    fn left_out(&mut self, conv: ConvId) {
        let shown = match &conv {
            ConvId::Direct(p) => self.st.contacts.contains_key(p),
            ConvId::Group(g) => self.st.groups.contains_key(g),
        };
        if !shown {
            return;
        }
        let count = self.st.left_out.entry(conv).or_default();
        *count = count.saturating_add(1);
        self.dirty = true;
        self.emit_conv(&conv);
    }

    /// Something that `from` sent in `conv` is dropped: it was too much.
    pub(super) fn flooded(&mut self, conv: ConvId, from: IdentityKey) {
        let known = match conv {
            ConvId::Direct(p) => self.st.trusts(&p),
            ConvId::Group(g) => self.st.groups.get(&g).is_some_and(|g| g.accepted),
        };
        self.left_out(conv);
        self.notice(About::Flood(known.then_some(conv)), |e| {
            if !known {
                return text!(
                    "Someone who is not one of your contacts sends too much at once: the rest is \
                     left out."
                );
            }
            let name = e.name_in(&conv, &from);
            text!(
                "%{name} sends too much at once: the rest is left out.",
                name = name
            )
        });
    }

    /// A message of a group is dropped: what opens it did not come.
    pub(super) fn unopened(&mut self, g: GroupId) {
        let Some(group) = self.st.groups.get(&g) else {
            return self.never_read();
        };
        let group = group.state.name.clone();
        self.left_out(ConvId::Group(g));
        self.notice(About::Unopened(g), |_| {
            text!(
                "Messages of “%{group}” are left out: the keys to read them did not come.",
                group = group
            )
        });
    }

    /// `from` wrote where they may not: they lost the right to, and may not
    /// know it yet.
    pub(super) fn may_not_write(&mut self, conv: ConvId, from: IdentityKey, ts: u64) {
        if self.takes(conv, from, 1.0, ts) {
            self.left_out(conv);
        }
    }

    /// The user saw how many messages of `conv` were left out.
    pub(super) fn left_out_seen(&mut self, conv: ConvId) {
        if self.st.left_out.remove(&conv).is_some() {
            self.dirty = true;
            self.emit_conv(&conv);
        }
    }

    /// These devices had no room for a message of ours in `g`. Whoever has
    /// another one gets it there.
    pub(super) fn no_room(&mut self, g: GroupId, full: &[IdentityKey]) {
        let owners: BTreeSet<_> = full.iter().filter_map(|d| self.owner(d)).collect();
        let me = self.me();
        let none =
            |p: &IdentityKey| *p != me && self.devices_of(p).iter().all(|d| full.contains(d));
        let people: Vec<_> = owners.into_iter().filter(none).collect();
        let Some(&first) = people.first() else { return };
        self.notice(About::NoRoom(g), |e| match people.len() {
            1 => text!(
                "%{name} misses messages: too many wait for them already. They have to come online \
                 first.",
                name = e.name_in(&ConvId::Group(g), &first)
            ),
            n => Text::counted(
                "One member did not get your message: too many wait for them already.",
                "%{count} members did not get your message: too many wait for them already.",
                n as u64,
            ),
        });
    }

    /// So many messages found no room in our mailbox.
    pub(super) fn mailbox_refused(&mut self, strangers: u32, others: u32) {
        let (s, o) = &mut self.notices.refused;
        *s = s.saturating_add(strangers);
        *o = o.saturating_add(others);
        self.say_refused();
    }

    /// Say what was refused since the last time, once it is time.
    pub(super) fn say_refused(&mut self) {
        let (strangers, others) = self.notices.refused;
        if (strangers, others) == (0, 0) || !self.notices.due(About::Mailbox, now_millis()) {
            return;
        }
        self.notices.refused = (0, 0);
        if strangers > 0 {
            self.emit(Event::Notice(Text::counted(
                "The relay refused a message from someone you do not know: too many came at once.",
                "The relay refused %{count} messages from people you do not know: too many came \
                 at once.",
                strangers.into(),
            )));
        }
        if others > 0 {
            self.emit(Event::Notice(Text::counted(
                "The relay refused a message for you: too many waited already.",
                "The relay refused %{count} messages for you: too many waited already.",
                others.into(),
            )));
        }
    }

    pub(super) fn name_in(&self, conv: &ConvId, person: &IdentityKey) -> String {
        if let Some(c) = self.st.contacts.get(person) {
            // the user may have given them none
            let own = c.announced.clone().filter(|_| c.name == short(person));
            return own.unwrap_or_else(|| c.name.clone());
        }
        let ConvId::Group(g) = conv else {
            return short(person);
        };
        let group = self.st.groups.get(g);
        let said = group.and_then(|g| g.people.get(person));
        said.map_or_else(|| short(person), |p| p.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;

    const FLOOD: &str = "%{name} sends too much at once: the rest is left out.";
    const STRANGER: &str =
        "Someone who is not one of your contacts sends too much at once: the rest is left out.";

    fn person(n: u8) -> IdentityKey {
        [n; 32]
    }

    impl Bench {
        /// What the user was told since the last call.
        fn noticed(&mut self) -> Vec<String> {
            let all = std::iter::from_fn(|| self.events.try_recv().ok());
            all.filter_map(|e| match e {
                Event::Notice(t) | Event::Error(t) => Some(t.to_string()),
                _ => None,
            })
            .collect()
        }

        /// As if what was said was said long ago.
        fn long_after(&mut self) {
            for at in self.e.notices.last.values_mut() {
                *at -= AGAIN_MS;
            }
        }

        fn is_friend(&mut self, id: IdentityKey, name: &str) {
            self.knows(id);
            let name = name.into();
            self.e.command(Command::AddContact { id, name });
        }

        fn team(&mut self, others: &[IdentityKey]) -> GroupId {
            let me = self.e.me();
            let members = [&[me], others].concat();
            let state = GroupState::new("team".into(), me, members);
            let id = state.id;
            self.e.st.groups.insert(id, Group::new(state, me, true));
            id
        }

        fn flood(&mut self, conv: ConvId, from: IdentityKey, times: usize) {
            for _ in 0..times {
                self.e.takes(conv, from, guard::TALK_BURST + 1.0, 0);
            }
        }

        fn left_out_of_contact(&self, id: &IdentityKey) -> u32 {
            self.e.contact_view(id).unwrap().left_out
        }
    }

    #[test]
    fn the_same_is_said_once_in_a_while() {
        let mut n = Notices::default();
        assert!(n.due(About::Broken, 1000));
        assert!(!n.due(About::Broken, 999 + AGAIN_MS));
        assert!(n.due(About::Crowded, 999 + AGAIN_MS));
        assert!(n.due(About::Broken, 1000 + AGAIN_MS));
        assert_eq!(AGAIN_MS, 600_000);
    }

    #[tokio::test]
    async fn a_flood_is_said_once_and_counted() {
        let mut b = Bench::new("told-flood");
        b.is_friend(*PEER, "Bob");
        b.noticed();
        b.flood(*DIRECT, *PEER, 3);
        assert_eq!(b.noticed(), [FLOOD.replace("%{name}", "Bob")]);
        assert_eq!(b.left_out_of_contact(&PEER), 3);
        b.long_after();
        b.flood(*DIRECT, *PEER, 1);
        assert_eq!(b.noticed().len(), 1, "again, later");
        b.e.dirty = false;
        b.e.command(Command::LeftOutSeen(*DIRECT));
        assert_eq!(b.left_out_of_contact(&PEER), 0);
        assert!(std::mem::take(&mut b.e.dirty));
        b.e.command(Command::LeftOutSeen(*DIRECT));
        assert!(!b.e.dirty, "nothing to forget");
        // ours are not counted by what others may send
        let me = b.e.me();
        b.flood(*DIRECT, me, 1);
        assert!(b.noticed().is_empty());
    }

    #[tokio::test]
    async fn strangers_make_one_notice_however_many_they_are() {
        let mut b = Bench::new("told-strangers");
        for n in 1..=5 {
            b.knows(person(n));
            let hello = Message::text(random(), 0, "hello".into());
            b.e.direct(person(n), 0, DirectContent::Message(hello));
            b.flood(ConvId::Direct(person(n)), person(n), 2);
        }
        assert_eq!(b.noticed(), [STRANGER]);
        assert_eq!(b.left_out_of_contact(&person(5)), 2);
        // nothing is kept of who is not even a request
        b.flood(ConvId::Direct(person(9)), person(9), 1);
        assert_eq!(b.e.st.left_out.len(), 5);
    }

    #[tokio::test]
    async fn a_contact_goes_by_the_name_we_gave_else_by_their_own() {
        let mut b = Bench::new("told-contact");
        b.is_friend(*PEER, &short(&PEER));
        assert_eq!(b.e.name_in(&DIRECT, &PEER), short(&PEER));
        b.e.st.contacts.get_mut(&*PEER).unwrap().announced = Some("Robert".into());
        assert_eq!(b.e.name_in(&DIRECT, &PEER), "Robert");
        b.is_friend(*PEER, "Bob");
        assert_eq!(b.e.name_in(&DIRECT, &PEER), "Bob");
    }

    #[tokio::test]
    async fn a_member_is_named_as_they_are_in_the_group() {
        let mut b = Bench::new("told-member");
        let g = b.team(&[*PEER, person(2)]);
        let conv = ConvId::Group(g);
        assert_eq!(b.e.name_in(&conv, &PEER), short(&PEER));
        assert_eq!(b.e.name_in(&DIRECT, &PEER), short(&PEER));
        let said = Person {
            name: "Bobby".into(),
            picture: None,
            status: None,
        };
        let group = b.e.st.groups.get_mut(&g).unwrap();
        group.people.insert(*PEER, said);
        b.flood(conv, *PEER, 1);
        assert_eq!(b.noticed(), [FLOOD.replace("%{name}", "Bobby")]);
        assert_eq!(b.e.group_view(&g).unwrap().left_out, 1);
        // a group not accepted yet is one of strangers
        b.e.st.groups.get_mut(&g).unwrap().accepted = false;
        b.flood(conv, *PEER, 1);
        assert_eq!(b.noticed(), [STRANGER]);
        b.e.st.forget(&conv);
        assert!(b.e.st.left_out.is_empty());
    }

    #[tokio::test]
    async fn messages_that_cannot_be_opened_are_told() {
        let mut b = Bench::new("told-unopened");
        let g = b.team(&[*PEER]);
        b.e.unopened([9; 16]);
        assert_eq!(b.noticed().len(), 1, "a group we do not know");
        let mut key = OwnSenderKey::generate();
        for _ in 0..PENDING_GROUP_MAX + 2 {
            let msg = key.encrypt(g, *PEER, &[b.e.me()], &[]);
            b.e.group_message(msg, 0);
        }
        let text = "Messages of “team” are left out: the keys to read them did not come.";
        assert_eq!(b.noticed(), [text]);
        assert_eq!(b.e.group_view(&g).unwrap().left_out, 2);
    }

    #[tokio::test]
    async fn who_has_no_room_on_any_device_is_named() {
        let mut b = Bench::new("told-no-room");
        let (bob, eve) = (*PEER, person(2));
        b.is_friend(bob, "Bob");
        b.is_friend(eve, "Eve");
        b.has_devices(bob, 5, &[person(11), person(12)]);
        let eves = b.e.devices_of(&eve).to_vec();
        let g = b.team(&[bob, eve]);
        b.noticed();
        let sends = |b: &mut Bench, full: Vec<IdentityKey>| {
            b.long_after();
            b.e.enqueue(vec![bob], vec![1], Some((ConvId::Group(g), [1; 16])), false);
            let req = b.e.st.outbox.back().unwrap().req;
            b.e.server_msg(ServerMsg::Sent { req, full });
            b.noticed()
        };
        assert!(sends(&mut b, vec![]).is_empty());
        assert!(sends(&mut b, vec![person(11)]).is_empty(), "on the other");
        let ours = b.device();
        assert!(sends(&mut b, vec![ours]).is_empty(), "our own");
        let both = vec![person(11), person(12)];
        let one =
            "Bob misses messages: too many wait for them already. They have to come online first.";
        assert_eq!(sends(&mut b, both.clone()), [one]);
        let two = "2 members did not get your message: too many wait for them already.";
        assert_eq!(sends(&mut b, [both, eves].concat()), [two]);
    }

    #[tokio::test]
    async fn what_the_relay_refused_adds_up_until_it_is_said() {
        let mut b = Bench::new("told-refused");
        let relay = |b: &mut Bench, strangers, others| {
            b.e.server_msg(ServerMsg::Refused { strangers, others });
            b.noticed()
        };
        let strangers =
            "The relay refused a message from someone you do not know: too many came at once.";
        assert_eq!(relay(&mut b, 1, 0), [strangers]);
        assert!(relay(&mut b, 2, 1).is_empty());
        assert!(relay(&mut b, 3, 1).is_empty());
        b.long_after();
        b.e.maintenance(now_millis());
        let all = [
            "The relay refused 5 messages from people you do not know: too many came at once.",
            "The relay refused 2 messages for you: too many waited already.",
        ];
        assert_eq!(b.noticed(), all);
        b.long_after();
        b.e.maintenance(now_millis());
        assert!(b.noticed().is_empty());
        let other = "The relay refused a message for you: too many waited already.";
        assert_eq!(relay(&mut b, 0, 1), [other]);
    }

    #[tokio::test]
    async fn a_network_that_sent_too_much_waits_and_knows() {
        let mut b = Bench::new("told-network");
        b.e.enqueue(vec![*PEER], vec![1], None, false);
        b.saved();
        let o = b.e.st.outbox.back_mut().unwrap();
        o.sent = true;
        let (req, code) = (o.req, ErrorCode::NetworkLimit);
        for _ in 0..2 {
            b.e.server_msg(ServerMsg::Error { req, code });
        }
        assert!(!b.e.st.outbox[0].sent, "sent again later");
        let text = "This relay keeps no more messages from your network for now: yours wait here \
                    and go out later.";
        assert_eq!(b.noticed(), [text]);
        // nor may anyone new come from there
        for (code, times) in [(ErrorCode::BadRequest, 0), (code, 1)] {
            b.e.server_msg(ServerMsg::Error { req: 0, code });
            assert_eq!(b.noticed().len(), times, "{code:?}");
        }
        b.e.server_msg(ServerMsg::Error { req: 99, code });
        assert!(b.noticed().is_empty(), "of another request");
    }

    #[tokio::test]
    async fn a_relay_that_takes_no_connection_is_told() {
        let mut b = Bench::new("told-crowded");
        for (reason, times) in [("no route", 0), (crate::net::CROWDED, 1)] {
            b.e.net_event(NetEvent::Offline {
                retry_in_ms: Some(1000),
                reason: reason.into(),
            });
            assert_eq!(b.noticed().len(), times, "{reason}");
        }
    }

    #[tokio::test]
    async fn we_do_not_send_what_others_would_drop() {
        let mut b = Bench::new("told-ours");
        b.is_friend(*PEER, "Bob");
        let write = |b: &mut Bench| {
            b.e.command(Command::SendText {
                conv: *DIRECT,
                channel: None,
                body: "hello".into(),
                reply: None,
            });
        };
        for _ in 0..guard::OUR_BURST as usize {
            write(&mut b);
        }
        assert!(b.noticed().is_empty());
        write(&mut b);
        let text = "Not sent: you send too much at once. Wait a minute.";
        assert_eq!(b.noticed(), [text]);
        let history = &b.e.st.history[&*DIRECT];
        let failed = |m: &&MessageView| m.status == MessageStatus::Failed;
        assert_eq!(history.iter().filter(failed).count(), 1);
        assert!(failed(&history.iter().last().unwrap()));
        let id = history.iter().next().unwrap().id;
        let change = Change::React {
            emoji: "👍".into(),
            on: true,
        };
        b.e.change(*DIRECT, id, change);
        assert_eq!(b.noticed(), [text]);
        let first = b.e.st.history[&*DIRECT].iter().next().unwrap();
        assert!(first.reactions.is_empty());
        b.e.command(Command::StartCall(*PEER));
        assert_eq!(b.noticed(), [text]);
        assert!(b.e.call.is_none());
        const { assert!(guard::OUR_BURST < guard::TALK_BURST) };
    }

    #[tokio::test]
    async fn a_message_that_made_the_app_fail_is_told() {
        let mut b = Bench::new("told-broken");
        for _ in 0..2 {
            b.e.survive(|_| panic!("on purpose"));
        }
        assert_eq!(b.noticed().len(), 1);
    }
}
