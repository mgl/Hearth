//! Who may reach us, as the user chose ([`Privacy`]), and the lock of the app.
//!
//! What a choice turns away, the user can count. Those turned away are told
//! only what they could know without us: an answer would tell a stranger that
//! this identity is in use, and who may not call us that we are there. Their
//! app says that this may be the reason. A contact who adds us to a group is
//! told: we would show among its members otherwise.

use super::*;
use crate::api::Alert;

impl Engine {
    pub(super) fn set_privacy(&mut self, p: Privacy) {
        if p != self.st.privacy {
            self.st.privacy = p;
            self.st.turned_away.clear();
            self.dirty = true;
            self.emit(Event::TurnedAway(0));
        }
        self.emit(Event::Privacy(p));
    }

    pub(super) fn let_call(&mut self, id: IdentityKey, on: bool) {
        if let Some(c) = self.st.contacts.get_mut(&id) {
            c.calls = on;
            self.dirty = true;
            self.emit_contact(&id);
        }
    }

    pub(super) fn people_away(&self) -> u32 {
        self.st.turned_away.len() as u32
    }

    /// Whether the user wants no such thing from `from`, who is then counted.
    pub(super) fn turn_away(&mut self, from: IdentityKey, c: &DirectContent) -> bool {
        if self.st.blocked.contains_key(&from) || !self.st.turns_away(&from, c) {
            return false;
        }
        let away = &mut self.st.turned_away;
        if away.len() < TURNED_AWAY_MAX && away.insert(from) {
            self.dirty = true;
            self.emit(Event::TurnedAway(self.people_away()));
        }
        if let DirectContent::GroupState(s) = c
            && self.st.trusts(&from)
        {
            self.send_direct(from, DirectContent::NotJoining { group: s.id }, None);
        }
        true
    }

    /// `from`, whom we added to a group, lets nobody do so.
    pub(super) fn not_joining(&mut self, from: IdentityKey, g: GroupId) {
        let me = self.me();
        let group = self.st.groups.get(&g).map(|gr| &gr.state);
        let Some(group) = group.filter(|s| s.members.contains(&from) && s.rank(&me).is_some())
        else {
            return;
        };
        self.emit(Event::Notice(text!(
            "%{name} lets nobody add them to a group. Send them a link to “%{group}” instead.",
            name = self.name_of(&from),
            group = group.name
        )));
        self.left_group(from, g);
    }

    // --------------------------------------------------------------- lock

    pub(super) fn lock(&mut self) {
        self.locked = self.storage.sealer.has_passphrase();
        self.emit(Event::Lock(match self.locked {
            true => LockState::Locked,
            false => LockState::Open,
        }));
    }

    pub(super) fn unlock(&mut self, p: &Passphrase) {
        let open = !self.locked || self.storage.sealer.opens_with(&p.0);
        self.locked = !open;
        self.emit(Event::Lock(match open {
            true => LockState::Open,
            false => LockState::WrongPassphrase,
        }));
    }

    /// An alert, without what it says and of whom while the app is locked.
    /// `key` is that of [`Engine::told`]: none for a request.
    pub(super) fn discreet(&self, key: Option<ConvId>, a: Alert) -> Alert {
        if !self.locked {
            return a;
        }
        // a number tells nothing, a name or a message does
        let says = a.body.values.iter().any(|(name, _)| name != "count");
        let body = match key {
            _ if !says => a.body,
            Some(_) => text!("New message"),
            None => Text::counted("1 new request", "%{count} new requests", 1),
        };
        Alert {
            title: "Hearth".to_string().into(),
            body,
            ..a
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::super::devices::tests::{carry, two_devices};
    use super::*;

    impl Bench {
        fn wants(&mut self, p: Privacy) {
            self.e.command(Command::SetPrivacy(p));
        }

        fn reported(&self) -> Vec<Event> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }

        /// The last count of people turned away since we last looked.
        fn away(&self) -> Option<u32> {
            let last = |e| match e {
                Event::TurnedAway(n) => Some(n),
                _ => None,
            };
            self.reported().into_iter().filter_map(last).next_back()
        }

        fn writes_to_us(&mut self, from: IdentityKey) {
            let text = Message::text(random(), 0, "hello".into());
            self.e.direct(from, 0, DirectContent::Message(text));
        }

        fn adds_us(&mut self, from: IdentityKey) -> GroupId {
            let state = GroupState::new("team".into(), from, vec![from, self.e.me()]);
            let g = state.id;
            self.e.direct(from, 0, DirectContent::GroupState(state));
            g
        }

        fn sent_to(&mut self, peer: IdentityKey) -> Vec<DirectContent> {
            let sent = self.e.st.pending_plain.remove(&peer);
            sent.into_iter().flatten().map(|p| p.content).collect()
        }

        /// Whether a call of `from` rings, and whether it is in the
        /// conversation.
        fn called(&mut self, from: IdentityKey) -> (bool, bool) {
            let call = random();
            let ts = now_millis();
            self.e.direct(from, ts, DirectContent::CallInvite { call });
            let rings = self.e.ringing.contains_key(&call);
            let last = self.e.st.history.get(&ConvId::Direct(from));
            let last = last.and_then(|h| h.back()).and_then(|m| m.call);
            (rings, last == Some(CallEnd::Missed))
        }
    }

    const NO_REQUESTS: Privacy = Privacy {
        requests: false,
        groups: Inviters::Contacts,
        calls: Callers::Contacts,
    };

    fn groups(groups: Inviters) -> Privacy {
        Privacy {
            groups,
            ..Privacy::default()
        }
    }

    #[tokio::test]
    async fn without_requests_only_who_we_added_writes_to_us() {
        let mut b = Bench::new("no-requests");
        let (waiting, stranger) = (random(), random());
        b.friend();
        b.writes_to_us(waiting);
        b.wants(NO_REQUESTS);
        assert_eq!(b.away(), Some(0));
        b.writes_to_us(stranger);
        b.writes_to_us(stranger);
        let profile = DirectContent::Profile {
            name: "Eve".into(),
            picture: None,
            status: None,
        };
        b.e.direct(stranger, 0, profile);
        b.adds_us(stranger);
        assert_eq!(b.away(), Some(1), "one person");
        assert!(!b.e.st.contacts.contains_key(&stranger) && b.e.st.groups.is_empty());
        assert!(b.sent_to(stranger).is_empty(), "told nothing");
        // who waited already, and our contacts
        b.writes_to_us(waiting);
        b.writes_to_us(*PEER);
        assert_eq!(b.e.st.contacts[&waiting].unread, 2);
        assert_eq!(b.e.st.contacts[&*PEER].unread, 1);
        let g = b.adds_us(*PEER);
        assert!(b.e.st.groups[&g].accepted);
        // but those who wait may not go on to groups
        b.adds_us(waiting);
        assert_eq!((b.away(), b.e.st.groups.len()), (Some(2), 1));

        let blocked = random();
        b.e.command(Command::Block(blocked));
        b.writes_to_us(blocked);
        assert_eq!(b.away(), None, "not counted");
        b.wants(NO_REQUESTS);
        assert_eq!((b.away(), b.e.people_away()), (None, 2), "no change");
        b.wants(Privacy::default());
        assert_eq!(b.away(), Some(0));
        b.writes_to_us(stranger);
        assert!(!b.e.st.contacts[&stranger].accepted);
    }

    #[tokio::test]
    async fn no_more_people_are_counted_than_the_profile_can_hold() {
        let mut b = Bench::new("turned-away");
        b.wants(NO_REQUESTS);
        for _ in 0..TURNED_AWAY_MAX + 5 {
            b.writes_to_us(random());
        }
        assert_eq!(b.e.people_away(), TURNED_AWAY_MAX as u32);
    }

    #[tokio::test]
    async fn a_contact_asks_before_adding_us_to_a_group() {
        let mut b = Bench::new("ask-groups");
        b.friend();
        b.wants(groups(Inviters::Ask));
        let g = b.adds_us(*PEER);
        assert!(!b.e.st.groups[&g].accepted);
        b.e.command(Command::Accept(ConvId::Group(g)));
        assert!(b.e.st.groups[&g].accepted);
        let g = b.adds_us(random());
        assert!(!b.e.st.groups[&g].accepted, "a stranger, as before");
        assert_eq!(b.e.people_away(), 0);
    }

    #[tokio::test]
    async fn nobody_adds_us_to_a_group_but_ourselves() {
        let mut b = Bench::new("no-groups");
        b.friend();
        let old = b.adds_us(*PEER);
        b.wants(groups(Inviters::Nobody));
        b.sent_to(*PEER);
        let g = b.adds_us(*PEER);
        assert!(!b.e.st.groups.contains_key(&g));
        let told = b.sent_to(*PEER);
        assert!(matches!(told[..], [DirectContent::NotJoining { group }] if group == g));
        let stranger = random();
        b.adds_us(stranger);
        assert!(b.sent_to(stranger).is_empty());
        assert_eq!((b.e.st.groups.len(), b.e.people_away()), (1, 2));

        // those we are in still change
        let mut state = b.e.st.groups[&old].state.clone();
        state.name = "club".into();
        state.admins[0].changes += 1;
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(b.e.st.groups[&old].state.name, "club");
        // a state that does not name us is no invitation
        let other = GroupState::new("x".into(), *PEER, vec![*PEER]);
        b.e.direct(*PEER, 0, DirectContent::GroupState(other));
        assert!(b.sent_to(*PEER).is_empty());
        // and a link is our own doing
        let state = GroupState::new("team".into(), *PEER, vec![*PEER, b.e.me()]);
        let g = state.id;
        b.e.st.joining.insert(g, [*PEER].into());
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert!(b.e.st.groups[&g].accepted);
    }

    #[tokio::test]
    async fn who_lets_nobody_add_them_leaves_the_group() {
        let mut b = Bench::new("not-joining");
        b.friend();
        let (name, members) = ("team".to_string(), vec![*PEER]);
        b.e.command(Command::CreateGroup { name, members });
        let g = *b.e.st.groups.keys().next().unwrap();
        let secret = b.e.st.groups[&g].state.secret;
        let notices = |b: &Bench| {
            let told = b.reported().into_iter();
            let texts = told.filter_map(|e| match e {
                Event::Notice(t) => Some(t.to_string()),
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        notices(&b);
        let no = DirectContent::NotJoining { group: g };
        b.e.direct(random(), 0, no.clone());
        assert!(notices(&b).is_empty(), "not a member");
        b.e.direct(*PEER, 0, no.clone());
        let told = "Ann lets nobody add them to a group. Send them a link to “team” instead.";
        assert_eq!(notices(&b), [told]);
        let state = &b.e.st.groups[&g].state;
        assert_eq!(state.members, [b.e.me()]);
        assert_ne!(state.secret, secret, "they had it");
        b.e.direct(*PEER, 0, no);
        assert!(notices(&b).is_empty(), "once");

        // a member who is no administrator has nothing to do
        let theirs = b.adds_us(*PEER);
        b.e.direct(*PEER, 0, DirectContent::NotJoining { group: theirs });
        assert_eq!(b.e.st.groups[&theirs].state.members.len(), 2);
    }

    #[tokio::test]
    async fn only_the_contacts_we_chose_ring() {
        let mut b = Bench::new("callers");
        b.friend();
        assert_eq!(b.called(*PEER), (true, false));
        b.e.ringing.clear();
        b.wants(Privacy {
            calls: Callers::Chosen,
            ..Privacy::default()
        });
        b.sent_to(*PEER);
        assert_eq!(b.called(*PEER), (false, true));
        assert!(b.sent_to(*PEER).is_empty(), "told nothing");
        assert_eq!(b.e.st.contacts[&*PEER].unread, 1);
        let let_call = |id, on| Command::LetCall { id, on };
        b.e.command(let_call(*PEER, true));
        assert!(b.e.contact_view(&PEER).unwrap().calls);
        assert!(b.called(*PEER).0);
        b.e.ringing.clear();
        b.e.command(let_call(*PEER, false));
        assert!(!b.called(*PEER).0);
        // a stranger never does
        let stranger = random();
        b.writes_to_us(stranger);
        b.e.command(let_call(stranger, true));
        assert_eq!(b.called(stranger), (false, false));
    }

    #[tokio::test]
    async fn our_devices_share_the_choice() {
        let (mut main, mut second) = two_devices("privacy");
        for b in [&mut main, &mut second] {
            b.online();
        }
        main.gets_keys_of(&mut second);
        second.gets_keys_of(&mut main);
        let (id, name) = (*PEER, "Ann".into());
        main.e.command(Command::AddContact { id, name });
        let p = Privacy {
            requests: false,
            groups: Inviters::Ask,
            calls: Callers::Chosen,
        };
        main.wants(p);
        main.e.command(Command::LetCall { id, on: true });
        main.e.command(Command::SetVerified { id, on: true });
        carry(&mut [&mut main, &mut second]).await;
        assert!(second.e.st.contacts[&id].verified);
        assert_eq!(second.e.st.privacy, p);
        assert!(second.e.st.rings_for(&PEER));
    }

    #[tokio::test]
    async fn who_turned_our_name_away_gets_it_once_they_add_us() {
        let mut b = Bench::new("name-again");
        b.e.command(Command::SetDisplayName("Zoe".into()));
        b.friend();
        let names = |b: &mut Bench| {
            let sent = b.sent_to(*PEER);
            let ours = |c: &&DirectContent| matches!(c, DirectContent::Profile { .. });
            sent.iter().filter(ours).count()
        };
        assert_eq!(names(&mut b), 1);
        let theirs = DirectContent::Profile {
            name: "Ann".into(),
            picture: None,
            status: None,
        };
        b.e.direct(*PEER, 0, theirs.clone());
        assert_eq!(names(&mut b), 1);
        b.e.direct(*PEER, 0, theirs);
        assert_eq!(names(&mut b), 0, "they have it");
    }

    #[tokio::test]
    async fn a_locked_app_opens_with_the_passphrase_and_tells_nothing_until_then() {
        let mut b = Bench::new("lock");
        b.friend();
        let states = |b: &Bench| {
            let told = b.reported().into_iter();
            let locks = told.filter_map(|e| match e {
                Event::Lock(l) => Some(l),
                _ => None,
            });
            locks.collect::<Vec<_>>()
        };
        let types = |p: &str| Command::Unlock(Passphrase(p.into()));
        b.e.command(Command::Lock);
        assert_eq!(states(&b), [LockState::Open], "nothing to type");
        let passphrase = Some(Passphrase("open sesame".into()));
        b.e.command(Command::SetPassphrase(passphrase));
        b.e.command(Command::Lock);
        assert_eq!(states(&b), [LockState::Locked]);

        let shown = |b: &mut Bench| {
            b.e.told.clear();
            let told = b.reported().into_iter();
            let alerts = told.filter_map(|e| match e {
                Event::Alert(a) => Some((a.title.to_string(), a.body.to_string())),
                _ => None,
            });
            alerts.collect::<Vec<_>>()
        };
        let hidden = |body: &str| [("Hearth".to_string(), body.to_string())];
        b.writes_to_us(*PEER);
        assert_eq!(shown(&mut b), hidden("New message"));
        b.adds_us(random());
        assert_eq!(shown(&mut b), hidden("1 new request"));
        let call = random();
        b.e.log_call(*PEER, &call, 0, false, CallEnd::Missed);
        assert_eq!(shown(&mut b), hidden("Missed call"));

        b.e.command(types("sesame"));
        assert_eq!(states(&b), [LockState::WrongPassphrase]);
        b.writes_to_us(*PEER);
        assert_eq!(shown(&mut b), hidden("New message"), "still locked");
        b.e.command(types("open sesame"));
        assert_eq!(states(&b), [LockState::Open]);
        b.writes_to_us(*PEER);
        assert_eq!(shown(&mut b), [("Ann".to_string(), "hello".to_string())]);
        assert!(b.e.st.history.contains_key(&*DIRECT));
        b.e.command(types("anything"));
        assert_eq!(states(&b), [LockState::Open], "it was not locked");
    }
}
