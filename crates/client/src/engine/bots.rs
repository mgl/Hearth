//! Bots in a group: a bot gets what is addressed to it as a message to it
//! alone, and nothing of the rest unless an administrator lets it read
//! everything ([`GroupState::reads`]).
//!
//! Each member's app sees to it by itself: a bot that is not to read the group
//! is not given the keys of what is said there.

use super::*;
use crate::commands::{BotCommand, Called, calls, clean_commands};
use crate::mentions::mentions;

impl Engine {
    /// This profile is a bot's, and these are its commands.
    pub(super) fn act_as_bot(&mut self, commands: Vec<BotCommand>) {
        let commands = Some(clean_commands(commands));
        if self.st.bot != commands {
            self.st.bot = commands;
            // it repeats links that others gave it, which its owner's machine
            // is not to open
            self.st.link_previews = false;
            self.profile_changed();
        }
    }

    /// Tell `to` that we are a bot, if we are.
    pub(super) fn tell_bot(&mut self, to: IdentityKey) {
        if let Some(commands) = self.st.bot.clone() {
            self.send_direct(to, DirectContent::Bot(commands), None);
        }
    }

    /// `from` says to us alone that they are a bot.
    pub(super) fn peer_bot(&mut self, from: IdentityKey, commands: Vec<BotCommand>) {
        for g in self.is_bot(from, commands) {
            self.pass_card(from, g, false, true);
        }
    }

    /// `from` is a bot with these commands. The groups they are in, if that is
    /// new.
    pub(super) fn is_bot(&mut self, from: IdentityKey, commands: Vec<BotCommand>) -> Vec<GroupId> {
        let theirs = |gr: &Group| gr.state.members.contains(&from);
        let groups = self.st.groups.iter().filter(|(_, gr)| theirs(gr));
        let groups: Vec<_> = groups.map(|(g, _)| *g).collect();
        if groups.is_empty() && !self.st.contacts.contains_key(&from) {
            return Vec::new();
        }
        let commands = clean_commands(commands);
        if self.st.bots.get(&from) == Some(&commands) {
            return Vec::new();
        }
        self.st.bots.insert(from, commands);
        self.forget_bots();
        self.dirty = true;
        self.emit_contact(&from);
        for g in &groups {
            self.mark_bots(*g);
            self.emit_group(g);
        }
        groups
    }

    /// Forget those who are nothing to us any more.
    fn forget_bots(&mut self) {
        let (contacts, groups) = (&self.st.contacts, &self.st.groups);
        let known = |id: &IdentityKey| {
            contacts.contains_key(id) || groups.values().any(|gr| gr.state.members.contains(id))
        };
        self.st.bots.retain(|id, _| known(id));
    }

    /// Note for all which members of a group we administer are bots, as they
    /// say: one may have been added before we knew.
    fn mark_bots(&mut self, g: GroupId) {
        let me = self.me();
        let Some(state) = self.st.groups.get(&g).map(|gr| &gr.state) else {
            return;
        };
        let new = |m: &&IdentityKey| {
            self.st.bots.contains_key(*m) && state.bot(m).is_none() && state.rank(m).is_none()
        };
        let new: Vec<_> = state.members.iter().filter(new).copied().collect();
        if state.rank(&me).is_some() && !new.is_empty() {
            self.edit_group(g, GroupEdit::AddBots(new));
        }
    }

    /// What follows from a change of what bots read, in a group that was
    /// `before`.
    pub(super) fn bots_changed(&mut self, g: &GroupId, before: &GroupState) {
        let state = &self.st.groups[g].state;
        let all = |s: &GroupState, id: &IdentityKey| s.bot(id).is_some_and(|b| b.reads_all);
        let more = state.bots.iter().map(|b| b.id);
        let more: Vec<_> = more
            .filter(|id| all(state, id) && !all(before, id))
            .collect();
        let group = state.name.clone();
        for id in more {
            self.emit(Event::Notice(text!(
                "%{name}, a bot, now reads everything that is written in “%{group}”.",
                name = self.name_in(&ConvId::Group(*g), &id),
                group = group.clone()
            )));
        }
    }

    /// The bots that `m`, a message of a group, is addressed to, of those that
    /// do not read all.
    pub(super) fn bots_for(&self, g: &GroupId, m: &MessageView) -> Vec<IdentityKey> {
        let Some(gr) = self.st.groups.get(g) else {
            return Vec::new();
        };
        // bots do not talk to each other: they would never stop; and what is
        // forwarded was addressed to someone else
        if self.st.bot.is_some() || m.forwarded {
            return Vec::new();
        }
        let channel = m.channel.as_deref().unwrap_or_default();
        let answered = m.reply.as_ref().and_then(|r| {
            let h = self.st.history.get(&m.conv)?;
            Some(h.iter().rfind(|o| o.id == r.to)?.from)
        });
        let named = |id: &IdentityKey| {
            let commands = self.st.bots.get(id).map_or(&[][..], |c| c);
            let to_us = self.st.contacts.get(id).and_then(|c| c.announced.as_ref());
            let there = gr.people.get(id).map(|p| &p.name);
            let names = || to_us.into_iter().chain(there).filter(|n| !n.is_empty());
            // one that just came has yet to say how it is called
            names().next().is_none() && Called::parse(&m.body).is_some()
                || names().any(|n| calls(&m.body, n, commands) || !mentions(&m.body, n).is_empty())
        };
        let limited = gr.state.bots.iter().filter(|b| !b.reads_all).map(|b| b.id);
        limited
            .filter(|b| gr.state.hears(b, channel))
            .filter(|b| m.from == *b || answered == Some(*b) || named(b))
            .collect()
    }

    /// Say `content` to those who read `channel`, and to these bots
    /// ([`Engine::bots_for`]).
    pub(super) fn group_send_with(
        &mut self,
        group: GroupId,
        channel: &str,
        bots: Vec<IdentityKey>,
        content: GroupContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        let me = self.me();
        let state = self.st.groups.get(&group).map(|gr| &gr.state);
        let reads = |s: &GroupState| s.members.iter().any(|m| *m != me && s.reads(m, channel));
        // with nobody else there, it is sent once the bots have it
        let alone = !bots.is_empty() && !state.is_some_and(reads);
        for bot in bots {
            let content = content.clone();
            let content = DirectContent::ToBot { group, content };
            self.send_direct(bot, content, msg.filter(|_| alone));
        }
        self.group_send(group, channel, content, msg.filter(|_| !alone));
    }

    /// `from` says this in a group to us, a bot.
    pub(super) fn told_as_bot(
        &mut self,
        from: IdentityKey,
        ts: u64,
        g: GroupId,
        content: GroupContent,
    ) {
        let group = self.st.groups.get(&g);
        let member = group.is_some_and(|gr| gr.state.members.contains(&from));
        // to anyone else, it would pass for what the whole group was told
        let about_all = matches!(content, GroupContent::Changed(_));
        if member && (self.st.bot.is_some() || about_all) {
            self.group_content(g, from, ts, content, &g);
        }
    }
}
