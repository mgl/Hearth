//! What is read and what is not, and who is told.
//!
//! The unread messages of a conversation, or of a channel of a group, are the
//! last ones: their number is enough to know them, and to mark as unread all
//! of those from one on.
//!
//! Nobody is told what we read unless we choose to, and then we are told what
//! they read. Authors get the ids of their messages ([`DirectContent::Read`]),
//! those of a few seconds together.

use super::*;

/// What was read waits that long before its author is told, for what is read
/// next.
pub(super) const RECEIPTS_WAIT: Duration = Duration::from_secs(2);
/// Messages said to be read at once, the last ones.
const RECEIPTS_AT_ONCE: usize = 256;

/// What we read lately, by author and by group, until they are told.
#[derive(Default)]
pub(super) struct Receipts {
    read: BTreeMap<(IdentityKey, Option<GroupId>), Vec<MsgId>>,
    since: Option<Instant>,
}

impl Receipts {
    /// Whether someone is still to be told.
    pub fn has_more(&self) -> bool {
        self.since.is_some()
    }
}

impl Engine {
    /// The count of a conversation, or of a channel of a group.
    pub(super) fn unread(&mut self, conv: &ConvId, channel: Option<&str>) -> Option<&mut u32> {
        match conv {
            ConvId::Direct(p) => self.st.contacts.get_mut(p).map(|c| &mut c.unread),
            ConvId::Group(g) => {
                let g = self.st.groups.get_mut(g)?;
                Some(g.unread.entry(channel?.to_string()).or_default())
            }
        }
    }

    /// How many messages are unread there, in all channels without one.
    pub(super) fn unread_in(&self, conv: &ConvId, channel: Option<&String>) -> u32 {
        match conv {
            ConvId::Direct(p) => self.st.contacts.get(p).map_or(0, |c| c.unread),
            ConvId::Group(g) => {
                let unread = self.st.groups.get(g).map(|g| &g.unread);
                let counts = unread.into_iter().flatten();
                let there = counts.filter(|(c, _)| channel.is_none_or(|only| only == *c));
                there.map(|(_, n)| n).sum()
            }
        }
    }

    /// One channel is read, or all of the conversation.
    pub(super) fn mark_read(&mut self, conv: ConvId, channel: Option<String>) {
        let channels = match (&conv, channel) {
            (ConvId::Direct(_), _) => vec![None],
            (ConvId::Group(_), Some(channel)) => vec![Some(channel)],
            (ConvId::Group(g), None) => {
                let unread = self.st.groups.get(g).map(|g| g.unread.keys());
                unread.into_iter().flatten().cloned().map(Some).collect()
            }
        };
        let mut some = false;
        for channel in channels {
            self.forget_channel_alerts(&conv, channel.as_ref());
            let there = self.unread_in(&conv, channel.as_ref());
            if there == 0 {
                continue;
            }
            some = true;
            self.note_read(conv, channel.as_ref(), there as usize);
            if let Some(n) = self.unread(&conv, channel.as_deref()) {
                *n = 0;
            }
        }
        // the other channels may still have alerts to come
        if self.unread_in(&conv, None) == 0 {
            self.forget_alerts(&conv);
        }
        if some {
            self.dirty = true;
            self.emit_conv(&conv);
        }
    }

    /// The message `from` and those after it are unread again.
    pub(super) fn mark_unread(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        from: Option<MsgId>,
    ) {
        let Some(h) = self.st.history.get(&conv) else {
            return;
        };
        let news = |m: &&MessageView| m.is_news();
        let first = match from {
            Some(id) => h.iter().rfind(|m| m.id == id),
            None => {
                (h.iter().rev().filter(news)).find(|m| channel.is_none() || m.channel == channel)
            }
        };
        let Some(first) = first else { return };
        let (id, channel) = (first.id, first.channel.clone());
        let there = h.iter().rev().filter(|m| m.channel == channel);
        let mut n = 0;
        for m in there {
            n += u32::from(m.is_news());
            if m.id == id {
                break;
            }
        }
        // without a message to start from, those already unread stay so
        if from.is_none() {
            n = n.max(self.unread_in(&conv, channel.as_ref()));
        }
        let Some(unread) = self.unread(&conv, channel.as_deref()) else {
            return;
        };
        if std::mem::replace(unread, n) != n {
            self.dirty = true;
            self.emit_conv(&conv);
        }
    }

    // ----------------------------------------------------------- receipts

    pub(super) fn set_receipts(&mut self, on: bool) {
        if on != self.st.receipts {
            self.st.receipts = on;
            self.receipts = Receipts::default();
            self.dirty = true;
        }
        self.emit(Event::Receipts(on));
    }

    /// Whether we say what we read there, and hear it.
    fn receipts_in(&self, conv: &ConvId) -> bool {
        self.st.receipts
            && match conv {
                // a stranger is not told that we saw their request
                ConvId::Direct(p) => self.st.trusts(p),
                ConvId::Group(g) => (self.st.groups.get(g))
                    .is_some_and(|g| g.accepted && g.state.members.len() <= RECEIPTS_MEMBERS),
            }
    }

    /// The last `n` messages there are read: their authors are to know.
    fn note_read(&mut self, conv: ConvId, channel: Option<&String>, n: usize) {
        if !self.receipts_in(&conv) {
            return;
        }
        let me = self.me();
        let Some(h) = self.st.history.get_mut(&conv) else {
            return;
        };
        let there = (0..h.len()).rev();
        let there = there.filter(|i| h[*i].is_news() && h[*i].channel.as_ref() == channel);
        let last = there.take(n.min(RECEIPTS_AT_ONCE));
        let new = last.filter(|i| h[*i].call.is_none() && !h[*i].read_by.contains(&me));
        let group = match conv {
            ConvId::Direct(_) => None,
            ConvId::Group(g) => Some(g),
        };
        // the oldest first; looked for before: what is borrowed to be changed
        // is saved again
        for i in new.collect::<Vec<_>>().into_iter().rev() {
            let m = h.get_mut(i).expect("just seen");
            m.read_by.push(me);
            // the device where it was read tells
            if !self.mirroring {
                let read = self.receipts.read.entry((m.from, group)).or_default();
                read.push(m.id);
                self.receipts.since.get_or_insert_with(Instant::now);
            }
        }
    }

    /// Tell the authors of what was read, once the first of it is `after` old.
    pub(super) fn tell_read(&mut self, after: Duration) {
        let since = self.receipts.since;
        if since
            .and_then(|at| at.elapsed().checked_sub(after))
            .is_none()
        {
            return;
        }
        for ((author, group), ids) in std::mem::take(&mut self.receipts).read {
            // blocked since they wrote, in a group or just now
            if self.st.blocked.contains_key(&author) {
                continue;
            }
            for ids in ids.chunks(RECEIPTS_AT_ONCE) {
                let ids = ids.to_vec();
                self.send_direct(author, DirectContent::Read { group, ids }, None);
            }
        }
    }

    /// `from` read these messages of ours. What is not ours, or said twice,
    /// changes nothing.
    pub(super) fn peer_read(&mut self, from: IdentityKey, group: Option<GroupId>, ids: &[MsgId]) {
        let conv = group.map_or(ConvId::Direct(from), ConvId::Group);
        let there = match conv {
            ConvId::Direct(_) => true,
            ConvId::Group(g) => {
                (self.st.groups.get(&g)).is_some_and(|g| g.state.members.contains(&from))
            }
        };
        if !there || !self.receipts_in(&conv) {
            return;
        }
        for id in ids.iter().take(RECEIPTS_AT_ONCE) {
            let all = self.st.history.get(&conv).into_iter().flatten();
            let ours = |m: &&MessageView| m.id == *id && m.outgoing && m.call.is_none();
            let new = |m: &MessageView| !m.read_by.contains(&from);
            if all.rev().find(ours).is_some_and(new)
                && let Some(m) = self.message(&conv, id)
            {
                m.read_by.push(from);
                let view = m.clone();
                self.dirty = true;
                self.emit(Event::MessageChanged(view));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::super::devices::tests::{carry, two_devices};
    use super::*;
    use crate::content::Message;

    const G: GroupId = [7; 16];
    const GROUP: ConvId = ConvId::Group(G);

    impl Bench {
        /// In a group of `members`, with two channels.
        fn in_group(&mut self, members: usize) {
            let (me, peer) = (self.e.me(), *PEER);
            let mut all = vec![me, peer];
            all.resize_with(members, random);
            let mut state = GroupState::new("Club".into(), peer, all);
            state.id = G;
            state.channels.push("plans".into());
            self.e.st.groups.insert(G, Group::new(state, peer, true));
        }

        fn hears_in(&mut self, channel: &str, id: u8) {
            let (channel, message) = (channel.into(), Message::text([id; 16], 1, "hi".into()));
            let content = GroupContent::Message { channel, message };
            self.e.group_content(G, *PEER, 1, content, &G);
        }

        fn hears_text(&mut self, id: u8) {
            let m = Message::text([id; 16], 1, "hi".into());
            self.e.direct(*PEER, 1, DirectContent::Message(m));
        }

        fn counts(&self) -> Vec<(String, u32)> {
            self.e.group_view(&G).unwrap().unread_in
        }

        fn unread_again(&mut self, conv: ConvId, channel: Option<&str>, from: Option<u8>) {
            self.e.command(Command::MarkUnread {
                conv,
                channel: channel.map(str::to_string),
                from: from.map(|id| [id; 16]),
            });
        }

        /// What the peer is told that we read, which it is no longer after.
        fn receipts(&mut self) -> Vec<(Option<GroupId>, Vec<u8>)> {
            self.e.tell_read(Duration::ZERO);
            let waiting = self.e.st.pending_plain.remove(&*PEER);
            let read = waiting
                .into_iter()
                .flatten()
                .filter_map(|p| match p.content {
                    DirectContent::Read { group, ids } => {
                        Some((group, ids.iter().map(|id| id[0]).collect()))
                    }
                    _ => None,
                });
            read.collect()
        }
    }

    fn count(channel: &str, n: u32) -> (String, u32) {
        (channel.into(), n)
    }

    #[tokio::test]
    async fn each_channel_is_read_on_its_own() {
        let mut b = Bench::new("channels");
        b.in_group(2);
        for (id, channel) in [(1, "general"), (2, "plans"), (3, "plans")] {
            b.hears_in(channel, id);
        }
        assert_eq!(b.counts(), [count("general", 1), count("plans", 2)]);
        assert_eq!(b.e.group_view(&G).unwrap().unread, 3);
        b.e.command(Command::ReadChannel(G, "plans".into()));
        assert_eq!(b.counts(), [count("general", 1)]);
        b.hears_in("plans", 4);
        // one that goes was unread in its channel only
        b.e.delete(GROUP, [1; 16]);
        assert_eq!(b.counts(), [count("plans", 1)]);
        b.e.delete(GROUP, [2; 16]);
        assert_eq!(b.counts(), [count("plans", 1)], "that one was read");
        b.hears_in("general", 5);
        b.e.command(Command::MarkRead(GROUP));
        assert_eq!(b.counts(), []);
        b.hears_in("general", 6);
        b.e.command(Command::ClearHistory(GROUP));
        assert_eq!(b.counts(), []);
    }

    #[tokio::test]
    async fn a_channel_that_goes_leaves_nothing_unread() {
        let mut b = Bench::new("gone");
        b.in_group(2);
        b.hears_in("plans", 1);
        let gr = b.e.st.groups.get_mut(&G).unwrap();
        let mut state = gr.state.clone();
        state.channels.pop();
        crate::admins::count(&mut state.admins, &PEER, 9);
        b.e.group_state(*PEER, state);
        assert_eq!(b.e.st.groups[&G].state.channels.len(), 1);
        assert_eq!(b.counts(), []);
    }

    #[tokio::test]
    async fn messages_are_unread_again_from_one_on() {
        let mut b = Bench::new("again");
        b.e.ensure_contact(*PEER, true);
        let unread = |b: &Bench| b.e.unread_in(&DIRECT, None);
        b.unread_again(*DIRECT, None, None);
        assert_eq!(unread(&b), 0, "there is none");
        for id in 1..=4 {
            b.hears_text(id);
        }
        b.e.command(Command::MarkRead(*DIRECT));
        b.e.dirty = false;
        b.unread_again(*DIRECT, None, None);
        assert_eq!((unread(&b), b.e.dirty), (1, true), "the last one");
        b.unread_again(*DIRECT, None, Some(2));
        assert_eq!(unread(&b), 3);
        b.unread_again(*DIRECT, None, None);
        assert_eq!(unread(&b), 3, "they still are");
        b.unread_again(*DIRECT, None, Some(4));
        assert_eq!(unread(&b), 1);
        b.e.dirty = false;
        b.unread_again(*DIRECT, None, Some(4));
        b.unread_again(*DIRECT, None, Some(9));
        assert_eq!((unread(&b), b.e.dirty), (1, false));

        b.in_group(2);
        for (id, channel) in [(11, "general"), (12, "plans"), (13, "general")] {
            b.hears_in(channel, id);
        }
        b.e.command(Command::MarkRead(GROUP));
        b.unread_again(GROUP, Some("plans"), None);
        assert_eq!(b.counts(), [count("plans", 1)]);
        b.unread_again(GROUP, None, None);
        assert_eq!(b.counts(), [count("general", 1), count("plans", 1)]);
        b.unread_again(GROUP, None, Some(11));
        assert_eq!(b.counts(), [count("general", 2), count("plans", 1)]);
    }

    #[tokio::test]
    async fn an_alert_to_come_goes_with_its_channel() {
        let mut b = Bench::new("alerts-of-channels");
        b.in_group(2);
        b.hears_in("general", 1);
        b.hears_in("plans", 2);
        let waits = |b: &Bench| b.e.told[&Some(GROUP)].more.is_some();
        assert!(waits(&b));
        b.e.command(Command::ReadChannel(G, "general".into()));
        assert!(waits(&b), "it is about the other one");
        b.hears_in("general", 3);
        b.hears_in("plans", 4);
        b.e.command(Command::ReadChannel(G, "plans".into()));
        assert!(!waits(&b));
        b.e.command(Command::ReadChannel(G, "general".into()));
        assert!(b.e.told.is_empty(), "all is read");
    }

    #[tokio::test]
    async fn nobody_is_told_what_we_read_unless_we_choose_to() {
        let mut b = Bench::new("receipts");
        b.e.ensure_contact(*PEER, true);
        b.hears_text(1);
        b.e.command(Command::MarkRead(*DIRECT));
        assert_eq!(b.receipts(), []);
        b.e.command(Command::SetReceipts(true));
        b.hears_text(2);
        b.hears_text(3);
        b.e.command(Command::MarkRead(*DIRECT));
        b.e.tell_read(RECEIPTS_WAIT);
        assert!(b.e.receipts.since.is_some(), "what comes next goes with it");
        assert_eq!(b.receipts(), [(None, vec![2, 3])]);
        // once each
        b.unread_again(*DIRECT, None, Some(3));
        b.e.command(Command::MarkRead(*DIRECT));
        assert_eq!(b.receipts(), []);
        // off before it was told
        b.hears_text(4);
        b.e.command(Command::MarkRead(*DIRECT));
        b.e.command(Command::SetReceipts(false));
        assert_eq!(b.receipts(), []);
    }

    #[tokio::test]
    async fn a_stranger_and_a_large_group_are_not_told() {
        let mut b = Bench::new("not-told");
        b.e.command(Command::SetReceipts(true));
        b.hears_text(1);
        b.e.command(Command::MarkRead(*DIRECT));
        assert_eq!(b.receipts(), []);
        for (members, told) in [(RECEIPTS_MEMBERS, true), (RECEIPTS_MEMBERS + 1, false)] {
            b.in_group(members);
            let id = 10 + u8::from(told);
            b.hears_in("plans", id);
            b.e.command(Command::ReadChannel(G, "plans".into()));
            let expected = told.then(|| (Some(G), vec![id]));
            assert_eq!(b.receipts(), Vec::from_iter(expected), "{members}");
        }
        b.in_group(2);
        b.e.st.groups.get_mut(&G).unwrap().accepted = false;
        b.hears_in("plans", 20);
        b.e.command(Command::MarkRead(GROUP));
        assert_eq!(b.receipts(), [], "an invitation");
    }

    #[tokio::test]
    async fn who_is_blocked_is_not_told_what_we_read() {
        let mut b = Bench::new("receipts-blocked");
        b.e.command(Command::SetReceipts(true));
        b.in_group(3);
        b.hears_in("plans", 1);
        b.hears_in("general", 2);
        b.e.command(Command::ReadChannel(G, "plans".into()));
        b.e.command(Command::Block(*PEER));
        assert_eq!(b.receipts(), [], "blocked before they were told");
        b.e.command(Command::MarkRead(GROUP));
        assert_eq!(b.receipts(), [], "and before we read");
        assert_eq!(b.e.st.history[&GROUP][1].read_by, [b.e.me()]);
    }

    #[tokio::test]
    async fn a_long_absence_is_told_by_its_last_messages() {
        let mut b = Bench::new("absence");
        b.e.command(Command::SetReceipts(true));
        b.e.ensure_contact(*PEER, true);
        for i in 0..=RECEIPTS_AT_ONCE {
            let m = Message::text((i as u128).to_be_bytes(), 1, "hi".into());
            b.e.incoming(*DIRECT, None, *PEER, i as u64 * 60_000, m, false);
        }
        b.e.command(Command::MarkRead(*DIRECT));
        let told = b.receipts();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].1.len(), RECEIPTS_AT_ONCE);
        let h = &b.e.st.history[&*DIRECT];
        assert!(h[0].read_by.is_empty() && !h[1].read_by.is_empty());
    }

    #[tokio::test]
    async fn who_read_our_messages_shows_when_we_tell_too() {
        let mut b = Bench::new("read-by");
        b.e.ensure_contact(*PEER, true);
        b.hears_text(1);
        let (conv, body) = (*DIRECT, "hello".to_string());
        b.e.command(Command::SendText {
            conv,
            channel: None,
            body,
            reply: None,
        });
        let id = b.e.st.history[&conv][1].id;
        let reads = |b: &mut Bench, group, ids: &[MsgId]| {
            b.e.dirty = false;
            while b.events.try_recv().is_ok() {}
            let ids = ids.to_vec();
            b.e.direct(*PEER, 1, DirectContent::Read { group, ids });
            let events = std::iter::from_fn(|| b.events.try_recv().ok());
            let shown = events.filter(|e| matches!(e, Event::MessageChanged(_)));
            (shown.count(), b.e.dirty)
        };
        assert_eq!(reads(&mut b, None, &[id]), (0, false), "it is off");
        b.e.command(Command::SetReceipts(true));
        let theirs = [1; 16];
        assert_eq!(reads(&mut b, None, &[theirs, [9; 16]]), (0, false));
        assert_eq!(reads(&mut b, Some(G), &[id]), (0, false), "no such group");
        assert_eq!(reads(&mut b, None, &[theirs, id, id]), (1, true));
        assert_eq!(reads(&mut b, None, &[id]), (0, false), "known");
        assert_eq!(b.e.st.history[&conv][1].read_by, [*PEER]);

        b.in_group(2);
        b.e.command(Command::SendText {
            conv: GROUP,
            channel: None,
            body: "all".into(),
            reply: None,
        });
        let id = b.e.st.history[&GROUP][0].id;
        assert_eq!(reads(&mut b, Some(G), &[id]), (1, true));
        // no longer a member
        b.e.st.groups.get_mut(&G).unwrap().state.members.pop();
        b.e.st
            .history
            .get_mut(&GROUP)
            .unwrap()
            .get_mut(0)
            .unwrap()
            .read_by
            .clear();
        assert_eq!(reads(&mut b, Some(G), &[id]), (0, false));
    }

    #[tokio::test]
    async fn our_devices_read_together_and_one_tells() {
        let (mut main, mut second) = two_devices("read-together");
        for b in [&mut main, &mut second] {
            b.online();
        }
        main.gets_keys_of(&mut second);
        second.gets_keys_of(&mut main);
        main.e.command(Command::SetReceipts(true));
        carry(&mut [&mut main, &mut second]).await;
        assert!(second.e.st.receipts);
        for b in [&mut main, &mut second] {
            b.in_group(2);
            b.hears_in("general", 1);
            b.hears_in("plans", 2);
        }
        main.e.command(Command::ReadChannel(G, "plans".into()));
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(second.counts(), [count("general", 1)]);
        assert_eq!(second.receipts(), []);
        assert_eq!(main.receipts(), [(Some(G), vec![2])]);
        let said = main.e.st.did.clone();
        main.e.command(Command::ReadChannel(G, "plans".into()));
        assert_eq!(main.e.st.did, said, "all was read: nothing to tell");
        main.unread_again(GROUP, None, Some(2));
        carry(&mut [&mut main, &mut second]).await;
        assert_eq!(second.counts(), [count("general", 1), count("plans", 1)]);
        second.e.command(Command::MarkRead(GROUP));
        assert_eq!(
            second.receipts(),
            [(Some(G), vec![1])],
            "the other one is told"
        );
    }
}
