//! What administrators and moderators do about others in a group: delete their
//! messages, remove them, and ban them.
//!
//! An administrator changes the state of the group. A moderator may not
//! ([`crate::rights`]): they tell all members, who each check that they may
//! ([`GroupState::moderates`]), and the first administrator to hear of it
//! changes the state, with a new secret.

use super::*;

/// Messages deleted at once, at most: the last ones of who is banned.
pub(super) const REMOVED_AT_ONCE: usize = 500;
/// Someone who is in no group.
pub(super) const NOBODY: IdentityKey = [0; 32];

impl Engine {
    fn state_of(&self, g: &GroupId) -> Option<&GroupState> {
        self.st.groups.get(g).map(|gr| &gr.state)
    }

    /// Delete these messages of others for the whole group.
    pub(super) fn remove_messages(&mut self, g: GroupId, ids: &[MsgId]) {
        let (me, conv) = (self.me(), ConvId::Group(g));
        let mut by_channel: BTreeMap<String, Vec<MsgId>> = BTreeMap::new();
        let mut bots: BTreeMap<String, BTreeSet<IdentityKey>> = BTreeMap::new();
        for id in ids {
            let Some(m) = self.message(&conv, id).cloned() else {
                continue;
            };
            let from = m.from;
            let Some(channel) = m.channel.clone() else {
                continue;
            };
            if self.state_of(&g).is_some_and(|s| !s.moderates(&me, &from)) {
                self.error(text!("You may not delete the messages of this person."));
                return;
            }
            let had = bots.entry(channel.clone()).or_default();
            had.extend(self.bots_for(&g, &m));
            by_channel.entry(channel).or_default().push(*id);
        }
        for (channel, ids) in by_channel {
            if !self.may_send(conv, 1.0) {
                return;
            }
            self.messages_removed(g, me, &ids);
            let had = bots.remove(&channel).into_iter().flatten().collect();
            self.group_send_with(g, &channel, had, GroupContent::Remove { ids }, None);
        }
    }

    /// `from` deleted these messages of others.
    pub(super) fn messages_removed(&mut self, g: GroupId, from: IdentityKey, ids: &[MsgId]) {
        let conv = ConvId::Group(g);
        for id in ids.iter().take(REMOVED_AT_ONCE) {
            let author = self.message(&conv, id).map(|m| m.from);
            let Some(state) = self.state_of(&g) else {
                return;
            };
            if !state.moderates(&from, &author.unwrap_or(NOBODY)) {
                continue;
            }
            if author.is_none() {
                // it is still on its way: not to be shown once it is there
                self.st.mark_seen(*id);
                self.dirty = true;
                continue;
            }
            self.wipe(conv, *id, from);
        }
    }

    /// Leave nothing of a message, but that `by` deleted it.
    fn wipe(&mut self, conv: ConvId, id: MsgId, by: IdentityKey) {
        self.forget_file(conv, id);
        let history = self.st.history.get_mut(&conv);
        let found = history.and_then(|h| {
            let at = h.iter().rposition(|m| m.id == id)?;
            Some((at, h.get_mut(at)?))
        });
        let Some((at, m)) = found.filter(|(_, m)| m.removed.is_none()) else {
            return;
        };
        let was = m.clone();
        *m = MessageView {
            body: String::new(),
            attachment: None,
            reply: None,
            parts: None,
            edited: false,
            reactions: Vec::new(),
            pin: None,
            read_by: Vec::new(),
            preview: None,
            forwarded: false,
            removed: Some(by),
            channel: m.channel.take(),
            ..*m
        };
        let view = m.clone();
        self.dirty = true;
        self.emit(Event::MessageChanged(view));
        self.nothing_to_read(conv, &was, at);
    }

    pub(super) fn ban(&mut self, g: GroupId, member: IdentityKey, messages: bool) {
        let me = self.me();
        let Some(state) = self.state_of(&g) else {
            return;
        };
        let (administrator, there) = (state.rank(&me).is_some(), state.members.contains(&member));
        if !state.moderates(&me, &member) {
            self.error(text!("You may not ban this person."));
            return;
        }
        if messages {
            let all = self.st.history.get(&ConvId::Group(g)).into_iter().flatten();
            let theirs = all
                .rev()
                .filter(|m| m.from == member && m.removed.is_none());
            let ids: Vec<_> = theirs.map(|m| m.id).take(REMOVED_AT_ONCE).collect();
            self.remove_messages(g, &ids);
        }
        if !administrator {
            self.expel(g, member, true);
        } else if self.edit_group(g, GroupEdit::Ban(member)) && there {
            self.tell_removed(&g, member);
        }
    }

    /// Remove `member` as a moderator.
    pub(super) fn expel(&mut self, group: GroupId, member: IdentityKey, ban: bool) {
        let Some(state) = self.state_of(&group) else {
            return;
        };
        // the one who goes too
        for m in state.members.clone() {
            self.send_direct(m, DirectContent::Expel { group, member, ban }, None);
        }
        self.tell_own(&Own::Expelled { group, member });
        self.goes(member, group, GroupEdit::Remove(member));
    }

    /// `from` says that they removed `member`.
    pub(super) fn expelled(
        &mut self,
        from: IdentityKey,
        g: GroupId,
        member: IdentityKey,
        ban: bool,
    ) {
        let me = self.me();
        let Some(state) = self.state_of(&g) else {
            return;
        };
        if !state.moderates(&from, &member) {
            return;
        }
        if member == me {
            return self.put_out(&g);
        }
        let administrator = state.rank(&me).is_some();
        if !state.members.contains(&member) {
            // someone was faster, or they left
            if ban && administrator {
                self.edit_group(g, GroupEdit::Ban(member));
            }
            return;
        }
        let edit = match ban {
            true => GroupEdit::Ban(member),
            false => GroupEdit::Remove(member),
        };
        self.goes(member, g, edit);
    }

    /// We are no longer in this group, by the will of someone else.
    pub(super) fn put_out(&mut self, g: &GroupId) {
        let Some(name) = self.state_of(g).map(|s| s.name.clone()) else {
            return;
        };
        self.emit(Event::Notice(text!(
            "You were removed from “%{group}”.",
            group = name
        )));
        if self.call.as_ref().is_some_and(|c| c.is_in(g)) {
            self.leave_call();
        }
        self.drop_group(g);
    }
}
