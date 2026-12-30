//! What the user is told when a limit is reached: nothing is let go without
//! a word.

use super::*;

/// How long the relay keeps a message for who does not come for it.
const RELAY_KEEPS_MS: u64 = 30 * 24 * 3600 * 1000;

/// What the user was told already: once is enough while it lasts.
#[derive(Default)]
pub(super) struct Warned {
    requests: bool,
    unread: bool,
    /// Those who miss messages: a person, or members of a group.
    behind: HashSet<ConvId>,
}

impl Engine {
    /// Whether `text` is short enough to be sent whole.
    pub(super) fn sendable(&self, text: &str) -> bool {
        let short = text.trim().chars().count() <= MAX_MESSAGE;
        if !short {
            self.error(text!(
                "Not sent: a message has at most %{max} characters.",
                max = MAX_MESSAGE
            ));
        }
        short
    }

    /// A stranger's request was turned away.
    pub(super) fn turned_away(&mut self) {
        if !std::mem::replace(&mut self.warned.requests, true) {
            self.emit(Event::Notice(text!(
                "%{max} requests are waiting: new ones are turned away until you accept or refuse \
                 some.",
                max = REQUESTS_MAX
            )));
        }
    }

    /// Another request came in: the next one too many is worth a word again.
    pub(super) fn let_in(&mut self) {
        if self.warned.requests && self.st.requests() < REQUESTS_MAX {
            self.warned.requests = false;
        }
    }

    /// A message left before what opens it arrived.
    pub(super) fn never_read(&mut self) {
        if !std::mem::replace(&mut self.warned.unread, true) {
            self.emit(Event::Notice(text!(
                "Some messages could not be read and are lost: too many came before the keys that \
                 open them. Ask for them again if you miss any."
            )));
        }
    }

    /// Someone in `conv` does not get what we send.
    pub(super) fn falls_behind(&mut self, conv: ConvId) {
        if !self.warned.behind.insert(conv) {
            return;
        }
        self.error(match conv {
            ConvId::Direct(p) if p == self.me() => {
                text!(
                    "One of your devices misses messages: too many wait for it already. Open \
                     Hearth on it, or remove it in the settings."
                )
            }
            ConvId::Direct(p) => text!(
                "%{name} misses messages: too many wait for them already. They have to come \
                 online first.",
                name = self.name_of(&p)
            ),
            ConvId::Group(g) => {
                let name = self.st.groups.get(&g).map_or("", |g| &g.state.name);
                text!(
                    "Someone in “%{group}” misses messages: too many wait for them already. They \
                     have to come online first.",
                    group = name
                )
            }
        });
    }

    /// The relay did not take `o`, and will not.
    pub(super) fn refused(&mut self, o: OutboxItem, code: ErrorCode) {
        let full = code == ErrorCode::QueueFull;
        if let Some((conv, id)) = o.msg {
            let pending = |m: &mut MessageView| m.status == MessageStatus::Pending;
            if full && o.to.len() > 1 {
                // the others have it
                self.set_status(conv, id, MessageStatus::Sent);
            } else if self.message(&conv, &id).is_some_and(pending) && !self.leaving(&id) {
                self.set_status(conv, id, MessageStatus::Failed);
            }
        }
        if full {
            self.falls_behind(self.reader(&o));
        } else {
            self.error(text!(
                "Message refused by the server (%{error})",
                error = format!("{code:?}")
            ));
        }
    }

    /// The relay took `o`: who it is for has room again.
    pub(super) fn taken(&mut self, o: &OutboxItem) {
        if !self.warned.behind.is_empty() {
            let reader = self.reader(o);
            self.warned.behind.remove(&reader);
        }
    }

    /// Who `o` goes to: a person, or the members of a group.
    fn reader(&self, o: &OutboxItem) -> ConvId {
        match (o.msg, &o.to[..]) {
            (Some((conv @ ConvId::Group(_), _)), _) => conv,
            (_, [one, ..]) => ConvId::Direct(self.owner(one).unwrap_or(*one)),
            (Some((conv, _)), []) => conv,
            (None, []) => ConvId::Direct(self.me()),
        }
    }

    /// Whether a copy of a message is still to be sent.
    fn leaving(&self, id: &MsgId) -> bool {
        let is = |msg: &Option<(ConvId, MsgId)>| msg.is_some_and(|(_, m)| m == *id);
        let st = &self.st;
        st.outbox.iter().any(|o| is(&o.msg))
            || st.pending_plain.values().flatten().any(|p| is(&p.msg))
            || st.pending_envelopes.values().flatten().any(|p| is(&p.msg))
    }

    /// We are connected again: say if the relay may have let messages go.
    pub(super) fn back_after(&self, away: u64) {
        if away > RELAY_KEEPS_MS {
            self.emit(Event::Notice(text!(
                "It has been a while. The relay keeps messages for 30 days: those sent to you \
                 before that are lost."
            )));
        }
    }

    /// A group was to have `count` members: say if some stay out.
    pub(super) fn members_left_out(&self, count: usize) {
        if count > MAX_MEMBERS {
            self.error(text!(
                "A group has at most %{max} members: %{n} left out.",
                max = MAX_MEMBERS,
                n = count - MAX_MEMBERS
            ));
        }
    }

    /// `who` has a link to a group that is full.
    pub(super) fn no_place_for(&self, who: &IdentityKey, g: &GroupId) {
        let state = &self.st.groups[g].state;
        self.emit(Event::Notice(text!(
            "%{name} could not join “%{group}”: a group has at most %{max} members.",
            name = self.name_of(who),
            group = state.name,
            max = MAX_MEMBERS
        )));
    }
}
