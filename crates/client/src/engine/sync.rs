//! What our devices tell each other, so that all show the same.
//!
//! In a group, our other devices are recipients like any other. For the rest,
//! the device where something happens says so to the others ([`Own`]), which
//! do the same without telling anyone.

use super::*;

impl Engine {
    /// Our devices but this one.
    pub(super) fn other_devices(&self) -> Vec<IdentityKey> {
        let all = self.st.own_devices.keys();
        all.filter(|d| *d != self.id.public).collect()
    }

    pub(super) fn tell_own(&mut self, own: &Own) {
        if self.mirroring {
            return;
        }
        for d in self.other_devices() {
            self.send_to_device(d, DirectContent::Own(own.clone()), None);
        }
    }

    /// Tell our other devices what we send `peer`, if it shows.
    pub(super) fn tell_sent(&mut self, peer: IdentityKey, content: &DirectContent) {
        let shows = matches!(
            content,
            DirectContent::Message(_)
                | DirectContent::Forwarded(_)
                | DirectContent::Change { .. }
                | DirectContent::Lifetime(_)
        );
        if shows && let Ok(content) = encode(content) {
            self.tell_own(&Own::Sent { peer, content });
        }
    }

    /// The user does `c`: our other devices follow.
    pub(super) fn tell_did(&mut self, c: &Command) {
        let Some(about) = about(c).filter(|_| !self.mirroring) else {
            return;
        };
        // opening a conversation says so each time
        let read = match c {
            Command::MarkRead(conv) => self.unread_in(conv, None) == 0,
            Command::ReadChannel(g, channel) => {
                self.unread_in(&ConvId::Group(*g), Some(channel)) == 0
            }
            _ => false,
        };
        if read {
            return;
        }
        // after what we know of, even in the same millisecond or by a clock
        // that is behind
        let last = self.st.did.entry(about).or_default();
        let at = now_millis().max(*last + 1);
        *last = at;
        let command = Box::new(c.clone());
        self.tell_own(&Own::Did { command, at });
    }

    /// Do as our device `device` did, or take what it passes on.
    pub(super) fn own(&mut self, device: IdentityKey, ts: u64, own: Own) {
        match own {
            Own::Sent { peer, content } => {
                if let Ok(content) = decode(&content) {
                    self.sent_elsewhere(peer, content);
                }
            }
            Own::Did { command, at } => {
                let Some(about) = about(&command) else {
                    return;
                };
                let last = self.st.did.entry(about).or_default();
                if at > *last {
                    // one whose clock is ahead does not win for long
                    *last = at.min(now_millis());
                    self.dirty = true;
                    self.mirror(|e| e.command(*command));
                }
            }
            Own::Deleted { conv, id } => self.delete(conv, id),
            Own::Group(state) => {
                let g = state.id;
                self.group_state(self.me(), state);
                if let Some(gr) = self.st.groups.get_mut(&g).filter(|g| !g.accepted) {
                    gr.accepted = true;
                    self.emit_group(&g);
                }
            }
            Own::Call(call) => {
                if self.ringing.remove(&call).is_some() {
                    self.emit(Event::IncomingCallCancelled { call });
                }
                // the same name in the same room: one of them has to leave
                if self.call.as_ref().is_some_and(|c| c.id == call) {
                    self.mirror(|e| e.leave_call());
                }
            }
            Own::Voice { group, joined } => {
                let me = self.me();
                if self.st.groups.contains_key(&group) {
                    let there = self.st.in_voice.entry(group).or_default();
                    if joined {
                        there.insert(me);
                    } else {
                        there.remove(&me);
                    }
                    self.dirty = true;
                    self.emit_group(&group);
                }
            }
            Own::Names(names) => {
                self.st.device_names = names;
                self.dirty = true;
                self.emit(Event::OwnDevices(self.own_devices()));
            }
            // it lost the keys of the groups
            Own::Restored => {
                for own in self.st.own_keys.values_mut() {
                    own.sent_to.remove(&device);
                }
                self.dirty = true;
            }
            Own::Heard { from, content } => {
                if let Ok(content) = decode(&content)
                    && passed_on(&content)
                {
                    self.direct(from, ts, content);
                }
            }
            Own::HeardGroup {
                group,
                from,
                content,
            } => {
                let known = self.st.groups.get(&group);
                if known.is_some_and(|g| g.state.members.contains(&from)) {
                    self.group_content(group, from, ts, content);
                }
            }
        }
    }

    /// Run `f` as an echo of another of our devices, which has told everyone.
    fn mirror(&mut self, f: impl FnOnce(&mut Self)) {
        self.mirroring = true;
        f(self);
        self.mirroring = false;
    }

    fn sent_elsewhere(&mut self, peer: IdentityKey, content: DirectContent) {
        if peer == self.me() {
            return;
        }
        let conv = ConvId::Direct(peer);
        match content {
            DirectContent::Message(m) => self.said_to(peer, m, false),
            DirectContent::Forwarded(m) => self.said_to(peer, m, true),
            DirectContent::Change { id, change } => {
                self.changed(conv, self.me(), id, &change);
            }
            DirectContent::Lifetime(secs) => self.peer_lifetime(peer, secs),
            _ => {}
        }
    }

    fn said_to(&mut self, peer: IdentityKey, m: Message, forwarded: bool) {
        self.mirror(|e| e.ensure_contact(peer, true));
        self.said_elsewhere(ConvId::Direct(peer), None, m, forwarded);
        self.emit_contact(&peer);
    }

    /// We said `m` from another device.
    pub(super) fn said_elsewhere(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        mut m: Message,
        forwarded: bool,
    ) {
        if self.st.known(&m.id) {
            return;
        }
        m.ts = m.ts.min(now_millis()); // a clock ahead would keep it last
        let mut view = None;
        if let Some(file) = m.file.clone() {
            let Some((file, shown)) = transfer::accept(file) else {
                return;
            };
            self.st.files.insert(m.id, file);
            view = Some(shown);
        }
        self.show_outgoing(conv, channel, &m, view, forwarded);
        self.set_status(conv, m.id, MessageStatus::Sent);
    }

    // ------------------------------------------------- what the others missed

    /// `device`, of someone else, wrote to our devices of version `knows`.
    /// The main device passes it on to those added since.
    pub(super) fn pass_on(&mut self, from: IdentityKey, content: &DirectContent, knows: u64) {
        if self.others_missed(knows)
            && passed_on(content)
            && let Ok(content) = encode(content)
        {
            self.tell_own(&Own::Heard { from, content });
        }
    }

    /// The same for what `device` says in a group.
    pub(super) fn pass_on_group(
        &mut self,
        group: GroupId,
        device: &IdentityKey,
        from: IdentityKey,
        content: &GroupContent,
    ) {
        let knows = self.st.heard.get(device).copied().unwrap_or(0);
        if self.others_missed(knows) {
            let content = content.clone();
            self.tell_own(&Own::HeardGroup {
                group,
                from,
                content,
            });
        }
    }

    fn others_missed(&self, knows: u64) -> bool {
        self.st.root.is_some() && knows < self.st.own_devices.version()
    }
}

/// What a command is about, when our other devices do the same: of two about
/// the same thing, the later one wins.
fn about(c: &Command) -> Option<(u8, ConvId)> {
    use Command::*;
    Some(match c {
        MarkRead(conv) | MarkUnread { conv, .. } => (0, *conv),
        ReadChannel(g, _) => (0, ConvId::Group(*g)),
        SetConvAlerts { conv, .. } => (1, *conv),
        PinConv { conv, .. } => (2, *conv),
        ClearHistory(conv) => (3, *conv),
        RenameContact { id, .. } => (4, ConvId::Direct(*id)),
        AddContact { id, .. } | RemoveContact(id) | Block(id) | Unblock(id) => {
            (5, ConvId::Direct(*id))
        }
        Accept(conv) => (5, *conv),
        LeaveGroup(g) => (5, ConvId::Group(*g)),
        // the group lets in all our devices, whichever asked
        JoinGroup(invite) => (5, ConvId::Group(invite.group)),
        // of nobody: there is one name
        SetDisplayName(_) => (6, ConvId::Direct([0; 32])),
        SetPicture(_) => (7, ConvId::Direct([0; 32])),
        SetStatus(_) => (8, ConvId::Direct([0; 32])),
        SetSharing(_) => (9, ConvId::Direct([0; 32])),
        SetPrivacy(_) => (10, ConvId::Direct([0; 32])),
        LetCall { id, .. } => (11, ConvId::Direct(*id)),
        SetReceipts(_) => (12, ConvId::Direct([0; 32])),
        SetTyping(_) => (13, ConvId::Direct([0; 32])),
        SetVerified { id, .. } => (14, ConvId::Direct(*id)),
        _ => return None,
    })
}

/// Whether a device that missed `c` still has a use for it.
fn passed_on(c: &DirectContent) -> bool {
    use DirectContent::*;
    matches!(
        c,
        Message(_)
            | Forwarded(_)
            | Change { .. }
            | Lifetime(_)
            | Profile { .. }
            | Status(_)
            | Read { .. }
            | Member { .. }
            | GroupState(_)
            | GroupLeave { .. }
            | NotJoining { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::super::devices::tests::{carry, listed, two_devices};
    use super::*;

    /// A friend, and someone on two devices who knows them: everyone can
    /// write to everyone.
    async fn three(what: &str) -> (Bench, Bench, Bench) {
        let mut bob = Bench::new(&format!("{what}-bob"));
        let (mut main, mut second) = two_devices(what);
        for b in [&mut bob, &mut main, &mut second] {
            b.online();
        }
        bob.gets_devices_of(&main);
        for b in [&mut main, &mut second] {
            b.gets_devices_of(&bob);
            b.gets_keys_of(&mut bob);
            bob.gets_keys_of(b);
        }
        main.gets_keys_of(&mut second);
        second.gets_keys_of(&mut main);
        let (id, name) = (bob.e.me(), "Bob".into());
        main.e.command(Command::AddContact { id, name });
        let (id, name) = (main.e.me(), "Us".into());
        bob.e.command(Command::AddContact { id, name });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        (bob, main, second)
    }

    impl Bench {
        fn last(&self, conv: ConvId) -> &MessageView {
            self.e.st.history[&conv].back().expect("a message")
        }
    }

    #[tokio::test]
    async fn what_we_send_shows_on_our_other_devices() {
        let (mut bob, mut main, mut second) = three("sent").await;
        let (conv, us) = (ConvId::Direct(bob.e.me()), main.e.me());
        assert_eq!(second.e.st.contacts[&bob.e.me()].name, "Bob");
        second.writes(conv, "helo");
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let id = second.last(conv).id;
        let there = main.last(conv).clone();
        assert_eq!((there.id, there.from, there.outgoing), (id, us, true));
        assert_eq!(there.status, MessageStatus::Sent);
        assert_eq!(main.e.st.contacts[&bob.e.me()].unread, 0);

        main.e.command(Command::EditMessage {
            conv,
            id,
            body: "hello".into(),
        });
        let (emoji, on) = ("👍".to_string(), true);
        bob.e.command(Command::React {
            conv: ConvId::Direct(us),
            id,
            emoji,
            on,
        });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        for b in [&main, &second] {
            assert_eq!(b.last(conv).body, "hello");
            assert_eq!(b.last(conv).reactions.len(), 1);
        }
        assert_eq!(bob.last(ConvId::Direct(us)).body, "hello");
        let secs = Some(3600);
        second.e.command(Command::SetLifetime { conv, secs });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert_eq!(main.e.lifetime(&conv), secs);
        assert_eq!(bob.e.lifetime(&ConvId::Direct(us)), secs);
        second.e.command(Command::Forward {
            conv,
            id,
            to: conv,
            channel: None,
        });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let again = main.last(conv).clone();
        assert!(again.id != id && again.forwarded && again.outgoing);
        for m in [&again, bob.last(ConvId::Direct(us))] {
            // an hour from when it came
            let left = m.expires.unwrap() - m.ts;
            assert!(
                (3_600_000..3_660_000).contains(&left),
                "as all that is sent there"
            );
        }
        main.e
            .command(Command::DeleteMessage { conv, id: again.id });
        main.e.command(Command::DeleteMessage { conv, id });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(second.e.st.history[&conv].is_empty());

        // theirs, which goes from our devices only
        bob.writes(ConvId::Direct(us), "from bob");
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let id = main.last(conv).id;
        main.e.command(Command::DeleteMessage { conv, id });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(second.e.st.history[&conv].is_empty());
        assert_eq!(bob.last(ConvId::Direct(us)).body, "from bob");
    }

    #[tokio::test]
    async fn a_file_we_sent_opens_on_our_other_devices() {
        let (_, _, mut second) = three("file").await;
        let peer = random();
        let file = |size| FileRef {
            parts: vec![Part {
                blob: [1; 16],
                key: [2; 32],
            }],
            size,
            name: "cat.png".into(),
            mime: "image/png".into(),
            dims: None,
            duration_ms: None,
        };
        let sent = |id: u8, size| {
            let file = Some(file(size));
            let text = Message::text([id; 16], 5, String::new());
            DirectContent::Message(Message { file, ..text })
        };
        second.e.sent_elsewhere(peer, sent(1, 10));
        let conv = ConvId::Direct(peer);
        assert_eq!(second.last(conv).ts, 5);
        assert!(second.last(conv).attachment.is_some());
        assert!(second.e.st.files.contains_key(&[1; 16]));
        assert!(second.e.st.trusts(&peer));
        second.e.sent_elsewhere(peer, sent(1, 10));
        second.e.sent_elsewhere(peer, sent(2, u64::MAX));
        assert_eq!(second.e.st.history[&conv].len(), 1, "once, and valid");
        let ahead = Message::text([3; 16], u64::MAX, "hi".into());
        second.e.sent_elsewhere(peer, DirectContent::Message(ahead));
        assert!(second.last(conv).ts <= now_millis(), "a clock ahead");
    }

    #[tokio::test]
    async fn what_we_do_with_a_conversation_follows() {
        let (mut bob, mut main, mut second) = three("conv").await;
        let id = bob.e.me();
        let conv = ConvId::Direct(id);
        main.writes(conv, "hi");
        let name = "Bobby".to_string();
        main.e.command(Command::RenameContact { id, name });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert_eq!(second.e.st.contacts[&id].name, "Bobby");
        assert_eq!(second.e.st.history[&conv].len(), 1);
        main.e.command(Command::ClearHistory(conv));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(second.e.st.history.get(&conv).is_none_or(|h| h.is_empty()));

        // someone, then a group, that asks to reach us
        let stranger = random();
        for b in [&mut main, &mut second] {
            b.e.ensure_contact(stranger, false);
        }
        main.e.command(Command::Accept(ConvId::Direct(stranger)));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(second.e.st.trusts(&stranger));
        let (name, members) = ("Club".into(), vec![id]);
        main.e.command(Command::CreateGroup { name, members });
        let state = main.e.st.groups.values().next().unwrap().state.clone();
        let g = state.id;
        second
            .e
            .st
            .groups
            .insert(g, Group::new(state.clone(), stranger, false));
        second.e.own(main.device(), now_millis(), Own::Group(state));
        assert!(second.e.st.groups[&g].accepted);

        // one that Bob runs, who has yet to say that we left
        let state = GroupState::new("Bobs".into(), id, vec![id, main.e.me()]);
        let (bobs, id) = (id, state.id);
        for b in [&mut main, &mut second] {
            b.e.st
                .groups
                .insert(id, Group::new(state.clone(), bobs, true));
        }
        main.e.command(Command::LeaveGroup(id));
        for (to, payload) in main.envelopes().await {
            if to == [second.device()] {
                second.e.deliver(0, payload);
            }
        }
        assert!(!second.e.st.groups.contains_key(&id));
    }

    #[tokio::test]
    async fn settings_follow_and_the_last_one_wins() {
        let (mut bob, mut main, mut second) = three("did").await;
        let (id, us) = (bob.e.me(), main.e.me());
        let conv = ConvId::Direct(id);
        bob.writes(ConvId::Direct(us), "hi");
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert_eq!(second.e.st.contacts[&id].unread, 1);
        main.e.command(Command::MarkRead(conv));
        let read = main.envelopes().await;
        assert_eq!(read.len(), 1);
        main.e.command(Command::MarkRead(conv));
        assert!(main.envelopes().await.is_empty(), "nothing more to read");
        for (_, payload) in read {
            second.e.deliver(0, payload);
        }
        assert_eq!(second.e.st.contacts[&id].unread, 0);

        main.e.command(Command::SetDisplayName("Alice".into()));
        let pinned = true;
        main.e.command(Command::PinConv { conv, pinned });
        let away = Some(Status {
            text: "Away".into(),
            until: None,
        });
        main.e.command(Command::SetStatus(away.clone()));
        main.e.command(Command::SetTyping(true));
        let sent = main.envelopes().await;
        let to_bob = sent.iter().filter(|(to, _)| to == &[bob.device()]).count();
        assert_eq!(to_bob, 2, "our name and status");
        for (to, payload) in sent {
            if to == [second.device()] {
                second.e.deliver(0, payload);
            }
        }
        assert_eq!(second.e.st.display_name, "Alice");
        assert_eq!(second.e.st.status, away);
        assert!(second.e.st.typing && second.e.st.contacts[&id].pinned);
        assert!(second.envelopes().await.is_empty(), "an echo tells nobody");
        assert!(!second.e.mirroring);

        let now = now_millis();
        let device = main.device();
        let mute = |muted: bool, at| {
            let alerts = ConvAlerts {
                messages: muted.then_some(Tell::Nothing),
                everyone: None,
            };
            let command = Box::new(Command::SetConvAlerts { conv, alerts });
            Own::Did { command, at }
        };
        let muted = |b: &Bench| b.e.contact_view(&id).unwrap().muted;
        second.e.own(device, now, mute(true, 100));
        assert!(muted(&second));
        for at in [99, 100] {
            second.e.own(device, now, mute(false, at));
            assert!(muted(&second), "said before");
        }
        second.e.own(device, now, mute(false, 101));
        assert!(!muted(&second));
        // of a clock ahead: what we do next still counts
        second.e.own(device, now, mute(true, u64::MAX));
        assert!(muted(&second));
        assert!(second.e.st.did.values().all(|at| *at <= now_millis()));
        let relay = Own::Did {
            command: Box::new(Command::SetRelay("evil:1".into())),
            at: u64::MAX,
        };
        second.e.own(device, now, relay);
        assert!(
            second.e.st.relay.is_none(),
            "settings of a device stay on it"
        );
        main.e.command(Command::Block(id));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(second.e.st.blocked.contains_key(&id));
    }

    #[tokio::test]
    async fn our_groups_are_on_all_our_devices() {
        let (mut bob, mut main, mut second) = three("groups").await;
        let (name, members) = ("Club".into(), vec![bob.e.me()]);
        second.e.command(Command::CreateGroup { name, members });
        for (to, payload) in second.envelopes().await {
            if to == [main.device()] {
                main.e.deliver(0, payload);
            }
        }
        let g = *second.e.st.groups.keys().next().unwrap();
        assert!(main.e.st.groups.contains_key(&g));
        assert!(main.envelopes().await.is_empty(), "who made it says so");
        second.e.broadcast_group(&g);
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(main.e.st.groups[&g].accepted, "it is ours");
        assert!(bob.e.st.groups[&g].accepted, "from a contact");
        let club = ConvId::Group(g);
        let (group, name) = (g, "Crew".to_string());
        main.e.command(Command::RenameGroup { group, name });
        main.writes(club, "all of you");
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        for b in [&bob, &second] {
            assert_eq!(b.e.st.groups[&g].state.name, "Crew");
            assert_eq!(b.last(club).body, "all of you");
        }
        assert!(second.last(club).outgoing && !bob.last(club).outgoing);
        assert_eq!(second.last(club).status, MessageStatus::Sent);
        assert_eq!(second.e.st.groups[&g].unread.values().sum::<u32>(), 0);

        second.e.command(Command::LeaveGroup(g));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(main.e.st.groups.is_empty());
        let state = &bob.e.st.groups[&g].state;
        assert_eq!(state.members, [bob.e.me()]);
        assert_eq!(state.active().collect::<Vec<_>>(), [&bob.e.me()]);
    }

    #[tokio::test]
    async fn a_link_to_a_group_lets_in_all_our_devices() {
        let (mut bob, mut main, mut second) = three("link").await;
        // whose groups we do not join unasked
        for b in [&mut main, &mut second] {
            b.e.st.contacts.clear();
        }
        let (name, members) = ("Club".into(), vec![]);
        bob.e.command(Command::CreateGroup { name, members });
        let group = *bob.e.st.groups.keys().next().unwrap();
        bob.e.command(Command::SetGroupLink { group, on: true });
        let invite = GroupInvite {
            group,
            link: bob.e.st.groups[&group].state.link.unwrap(),
            name: "Club".into(),
            admins: vec![bob.e.me()],
            relay: None,
        };
        main.e.command(Command::JoinGroup(invite));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        for b in [&main, &second] {
            assert!(b.e.st.groups[&group].accepted && b.e.st.joining.is_empty());
        }
    }

    #[tokio::test]
    async fn our_picture_is_that_of_all_our_devices() {
        let (_, mut main, mut second) = three("picture").await;
        let ours = crate::picture::tests::picture(7);
        main.e.command(Command::SetPicture(Some(ours.clone())));
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(second.e.st.picture.as_deref(), Some(&ours));
        second.e.command(Command::SetPicture(None));
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(main.e.st.picture, None);
    }

    #[tokio::test]
    async fn what_a_device_does_last_wins_even_if_its_clock_is_behind() {
        let (_, mut main, mut second) = three("behind").await;
        main.e.command(Command::SetDisplayName("Ann".into()));
        carry(&mut [&mut main, &mut second]).await;
        // as if the main device were a minute ahead
        for b in [&mut main, &mut second] {
            for at in b.e.st.did.values_mut() {
                *at = now_millis() + 60_000;
            }
        }
        second.e.command(Command::SetDisplayName("Zoe".into()));
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(main.e.st.display_name, "Zoe");
    }

    #[tokio::test]
    async fn a_group_of_our_own_is_on_all_our_devices() {
        let (_, mut main, mut second) = three("alone").await;
        let (name, members) = ("Notes".into(), vec![]);
        main.e.command(Command::CreateGroup { name, members });
        let g = *main.e.st.groups.keys().next().unwrap();
        main.writes(ConvId::Group(g), "to do");
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(second.last(ConvId::Group(g)).body, "to do");
    }

    #[tokio::test]
    async fn a_call_is_taken_on_one_device() {
        let (mut bob, mut main, mut second) = three("calls").await;
        let (us, peer) = (main.e.me(), bob.e.me());
        for answers in [true, false] {
            bob.e.command(Command::StartCall(us));
            carry(&mut [&mut bob, &mut main, &mut second]).await;
            let call = *main.e.ringing.keys().next().unwrap();
            assert!(second.e.ringing.contains_key(&call));
            second.e.command(match answers {
                true => Command::AcceptCall(call),
                false => Command::DeclineCall(call),
            });
            carry(&mut [&mut bob, &mut main, &mut second]).await;
            assert!(main.e.ringing.is_empty() && main.e.call.is_none());
            assert_eq!(second.e.call.is_some(), answers);
            assert_eq!(bob.e.call.is_some(), answers);
            second.e.command(Command::LeaveCall);
            bob.e.command(Command::LeaveCall);
            carry(&mut [&mut bob, &mut main, &mut second]).await;
        }
        let missed = |m: &MessageView| m.call.is_some();
        let log = main.e.st.history.get(&ConvId::Direct(peer));
        assert!(!log.into_iter().flatten().any(missed), "not missed");
    }

    #[tokio::test]
    async fn we_are_once_in_a_voice_channel() {
        let (mut bob, mut main, mut second) = three("voice").await;
        let (us, members) = (main.e.me(), vec![bob.e.me()]);
        let name = "Club".into();
        main.e.command(Command::CreateGroup { name, members });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let g = *main.e.st.groups.keys().next().unwrap();
        let there = |b: &Bench| b.e.st.in_voice.get(&g).is_some_and(|v| v.contains(&us));
        main.e.command(Command::JoinVoice(g));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(there(&main) && there(&bob) && there(&second));
        second.e.command(Command::JoinVoice(g));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(main.e.call.is_none() && second.e.call.is_some());
        assert!(there(&main) && there(&bob) && there(&second));
        second.e.command(Command::LeaveCall);
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        assert!(!there(&main) && !there(&bob) && !there(&second));
    }

    #[tokio::test]
    async fn the_main_device_passes_on_what_a_new_one_missed() {
        let (mut bob, mut main, mut second) = three("missed").await;
        let us = main.e.me();
        let (name, members) = ("Club".into(), vec![us]);
        bob.e.command(Command::CreateGroup { name, members });
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let g = *bob.e.st.groups.keys().next().unwrap();
        let (club, conv) = (ConvId::Group(g), ConvId::Direct(us));
        let from_bob = ConvId::Direct(bob.e.me());
        // bob has not heard of the second device
        let root = main.e.st.root.clone().unwrap();
        let old = listed(&root, 1, &[&main]);
        let known = bob.e.st.people.get_mut(&us).unwrap();
        known.devices = old.verify(&us).unwrap();
        bob.e.st.own_keys.clear();
        bob.writes(conv, "just you");
        bob.writes(club, "just you here");
        let sent = bob.envelopes().await;
        assert!(sent.iter().all(|(to, _)| to == &[main.device()]));
        for (_, payload) in sent {
            main.e.deliver(now_millis(), payload);
        }
        carry(&mut [&mut main, &mut second]).await;
        for b in [&main, &second] {
            assert_eq!(b.heard(from_bob).len(), 1);
            assert_eq!(b.last(from_bob).body, "just you");
            assert_eq!(b.last(club).body, "just you here");
            assert_eq!(b.last(club).from, bob.e.me());
        }
        // he hears of it with the next message, and says so
        let devices = main.e.st.own_devices.clone();
        let person = us;
        bob.e
            .speaker(&main.device(), Some(Claim { person, devices }));
        carry(&mut [&mut bob, &mut main, &mut second]).await;
        let version = main.e.st.own_devices.version();
        assert_eq!(main.e.st.heard[&bob.device()], version);
        bob.writes(conv, "both of you");
        for (to, payload) in bob.envelopes().await {
            if to.contains(&main.device()) {
                main.e.deliver(now_millis(), payload);
            }
        }
        assert!(main.envelopes().await.is_empty(), "nothing to pass on");
        // only the main one does
        second.e.st.heard.clear();
        second.e.pass_on(us, &DirectContent::Lifetime(None), 0);
        assert!(second.envelopes().await.is_empty());
        let key = DirectContent::CallCancel { call: [1; 32] };
        main.e.pass_on(us, &key, 0);
        assert!(main.envelopes().await.is_empty(), "of no use later");
    }

    #[tokio::test]
    async fn strangers_do_not_speak_as_our_devices() {
        let (_, mut main, _) = three("strangers").await;
        let name = "Mallory".to_string();
        let own = || Own::Did {
            command: Box::new(Command::SetDisplayName(name.clone())),
            at: u64::MAX,
        };
        main.e.direct(random(), 0, DirectContent::Own(own()));
        assert_eq!(main.e.st.display_name, "");
        // nor does one of ours pass on what only a device can say
        let heard = Own::Heard {
            from: random(),
            content: encode(&DirectContent::Own(own())).unwrap(),
        };
        main.e.own(random(), 0, heard);
        assert_eq!(main.e.st.display_name, "");
        let groups = Own::HeardGroup {
            group: random(),
            from: random(),
            content: GroupContent::Change {
                id: random(),
                change: Change::Delete,
            },
        };
        main.e.own(random(), 0, groups);
    }

    #[tokio::test]
    async fn a_restored_device_gets_our_group_keys_again() {
        let (_, mut main, mut second) = three("again").await;
        let (name, members) = ("Notes".into(), vec![]);
        main.e.command(Command::CreateGroup { name, members });
        let g = *main.e.st.groups.keys().next().unwrap();
        main.writes(ConvId::Group(g), "one");
        carry(&mut [&mut main, &mut second]).await;
        assert!(main.e.st.own_keys[&g].sent_to.contains(&second.device()));
        second.e.st.restored = true;
        second.e.tell_restored();
        carry(&mut [&mut main, &mut second]).await;
        assert!(!main.e.st.own_keys[&g].sent_to.contains(&second.device()));
        let names = HashMap::from([(second.device(), "Phone".to_string())]);
        main.e.own(second.device(), 0, Own::Names(names));
        assert_eq!(main.e.own_devices()[1].name, "Phone");
    }
}
