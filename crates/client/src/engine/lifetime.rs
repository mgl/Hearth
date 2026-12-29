//! Messages that disappear: each says how long it lives once a device has it.

use super::*;
use crate::group::GroupEdit;

/// The shortest life of a message, in seconds: with less, someone could have
/// theirs gone before they are read.
const LIFETIME_MIN: u32 = 3600;

pub(super) fn bounded(secs: Option<u32>) -> Option<u32> {
    secs.map(|s| s.max(LIFETIME_MIN))
}

/// When what lives `secs` from `now` disappears.
pub(super) fn expiry(secs: Option<u32>, now: u64) -> Option<u64> {
    bounded(secs).map(|s| now + 1000 * u64::from(s))
}

impl Engine {
    pub(super) fn lifetime(&self, conv: &ConvId) -> Option<u32> {
        match conv {
            ConvId::Direct(p) => self.st.contacts.get(p)?.lifetime,
            ConvId::Group(g) => self.st.groups.get(g)?.state.lifetime,
        }
    }

    pub(super) fn set_lifetime(&mut self, conv: ConvId, secs: Option<u32>) {
        let secs = bounded(secs);
        match conv {
            ConvId::Direct(p) => {
                if self.keep_lifetime(p, secs) {
                    self.send_direct(p, DirectContent::Lifetime(secs), None);
                }
            }
            ConvId::Group(g) => {
                self.edit_group(g, GroupEdit::Lifetime(secs));
            }
        }
    }

    /// A contact chose how long our messages live; a stranger has no say.
    pub(super) fn peer_lifetime(&mut self, from: IdentityKey, secs: Option<u32>) {
        self.keep_lifetime(from, bounded(secs));
    }

    /// Whether it is another.
    fn keep_lifetime(&mut self, peer: IdentityKey, secs: Option<u32>) -> bool {
        let contact = self.st.contacts.get_mut(&peer);
        let Some(c) = contact.filter(|c| c.accepted && c.lifetime != secs) else {
            return false;
        };
        c.lifetime = secs;
        self.dirty = true;
        self.emit_contact(&peer);
        true
    }

    /// Forget the messages whose time has come.
    pub(super) fn expire(&mut self, now: u64) {
        let all = self.st.history.values().flatten();
        let over = all.filter(|m| m.expires.is_some_and(|at| at <= now));
        for (conv, id) in over.map(|m| (m.conv, m.id)).collect::<Vec<_>>() {
            self.delete(conv, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::*;
    use crate::content::Message;

    const HOUR: u32 = 3600;

    /// A bench with a contact, and what it told them of lifetimes.
    fn bench(what: &str) -> (Bench, IdentityKey) {
        let mut b = Bench::new(what);
        let peer = random();
        b.e.ensure_contact(peer, true);
        (b, peer)
    }

    fn told(b: &Bench, peer: IdentityKey) -> Vec<Option<u32>> {
        let waiting = b.e.st.pending_plain.get(&peer).into_iter().flatten();
        let lifetimes = waiting.filter_map(|p| match p.content {
            DirectContent::Lifetime(secs) => Some(secs),
            _ => None,
        });
        lifetimes.collect()
    }

    #[tokio::test]
    async fn both_sides_of_a_conversation_choose_how_long_messages_live() {
        let (mut b, peer) = bench("lifetime");
        let conv = ConvId::Direct(peer);
        for secs in [Some(1), Some(HOUR), None] {
            b.e.dirty = false;
            b.e.command(Command::SetLifetime { conv, secs });
            let kept = secs.map(|_| HOUR);
            assert_eq!(b.e.contact_view(&peer).unwrap().lifetime, kept);
            assert_eq!(b.e.dirty, secs != Some(HOUR));
        }
        assert_eq!(told(&b, peer), [Some(HOUR), None], "changes only");
        b.e.direct(peer, 0, DirectContent::Lifetime(Some(2)));
        assert_eq!(b.e.lifetime(&conv), Some(HOUR));
        assert_eq!(told(&b, peer).len(), 2, "no answer to theirs");

        let stranger = random();
        b.e.ensure_contact(stranger, false);
        b.e.direct(stranger, 0, DirectContent::Lifetime(Some(HOUR)));
        assert_eq!(b.e.lifetime(&ConvId::Direct(stranger)), None);
    }

    #[tokio::test]
    async fn messages_disappear_when_their_time_comes() {
        let (mut b, peer) = bench("expire");
        let conv = ConvId::Direct(peer);
        let hear = |b: &mut Bench, lifetime| {
            let message = Message {
                lifetime,
                ..Message::text(random(), 0, "hi".into())
            };
            b.e.direct(peer, 0, DirectContent::Message(message));
        };
        let left = |b: &Bench| b.e.st.history[&conv].len();
        let before = now_millis();
        hear(&mut b, None);
        hear(&mut b, Some(1));
        hear(&mut b, Some(2 * HOUR));
        let secs = Some(HOUR);
        b.e.command(Command::SetLifetime { conv, secs });
        b.e.command(Command::SendText {
            conv,
            channel: None,
            body: "ours".into(),
            reply: None,
        });
        b.e.command(Command::SendFile {
            conv,
            channel: None,
            name: "a.bin".into(),
            data: vec![1],
            caption: String::new(),
            reply: None,
            original: false,
        });
        b.e.maintenance(before + 1000 * u64::from(HOUR) - 1);
        assert_eq!(left(&b), 5);
        let after = now_millis();
        b.e.maintenance(after + 1000 * u64::from(HOUR));
        assert_eq!(left(&b), 2);
        b.e.maintenance(after + 2000 * u64::from(HOUR));
        assert_eq!(left(&b), 1, "the one that stays");
        assert_eq!(b.e.contact_view(&peer).unwrap().unread, 1);
    }

    #[tokio::test]
    async fn the_admin_chooses_for_a_group() {
        let (mut b, peer) = bench("group-lifetime");
        let members = vec![peer];
        let name = "Club".into();
        b.e.command(Command::CreateGroup { name, members });
        let g = *b.e.st.groups.keys().next().unwrap();
        let conv = ConvId::Group(g);
        for (secs, version) in [(Some(1), 2), (Some(HOUR), 2), (None, 3)] {
            b.e.command(Command::SetLifetime { conv, secs });
            assert_eq!(b.e.group_view(&g).unwrap().lifetime, secs.map(|_| HOUR));
            assert_eq!(b.e.st.groups[&g].state.changes_of(&b.e.me()), version);
        }
        let mut state = b.e.st.groups[&g].state.clone();
        state.admins[0].id = peer;
        b.e.st.groups.get_mut(&g).unwrap().state = state.clone();
        (state.lifetime, state.admins[0].changes) = (Some(3), 9);
        b.e.direct(peer, 0, DirectContent::GroupState(state));
        assert_eq!(b.e.lifetime(&conv), Some(HOUR), "no less");
    }
}
