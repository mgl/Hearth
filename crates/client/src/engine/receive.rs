//! Receiving: what the relay delivers is opened, traced back to a person, and
//! handed to what it is about.

use super::*;

impl Engine {
    /// A sealed envelope from the relay, which does not say who sent it nor
    /// whether it is a group message: a group of ours, by its hint, or else
    /// a direct message to us.
    pub(super) fn deliver(&mut self, ts: u64, tag: Tag, payload: Vec<u8>) {
        if let Some(message) = self.st.open_group(&payload) {
            self.group_message(Tagged { message, tag }, ts);
            return;
        }
        if self.answered(&payload) {
            return;
        }
        let opened = self
            .st
            .sessions
            .open(&self.id, &mut self.st.prekeys, &payload);
        match opened {
            Ok((device, plain)) => self.said(ts, device, &plain),
            // a group whose invite has not arrived yet, perhaps
            Err(CryptoError::NoSession) => {
                if !self.st.keep_sealed(PendingSealed { ts, tag, payload }) {
                    self.never_read();
                }
                self.dirty = true;
            }
            Err(CryptoError::Duplicate) => {}
            Err(e) => tracing::debug!("direct message rejected: {e}"),
        }
    }

    /// `device` sent us `plain`.
    fn said(&mut self, ts: u64, device: IdentityKey, plain: &[u8]) {
        let Ok(Direct {
            claim,
            knows,
            pass,
            content,
        }) = decode(plain)
        else {
            if self.owner(&device).is_none() {
                self.st.sessions.forget(&device);
            }
            return;
        };
        let speaker = self.speaker(&device, claim);
        if let Some(pass) = pass.filter(|_| speaker.is_some()) {
            self.st.passes.insert(device, pass);
        }
        match speaker {
            // each device writes in groups with its own key
            Some(_) if let DirectContent::SenderKey(d) = &content => {
                self.sender_key(device, d);
            }
            Some(from) if let DirectContent::Presence { key, beat } = &content => {
                self.presence_key(from, device, key, *beat);
            }
            Some(from) if from == self.me() => {
                if let DirectContent::Own(own) = content {
                    self.own(device, ts, own);
                }
            }
            Some(from) => {
                self.st.heard.insert(device, knows);
                self.pass_on(from, &content, knows);
                self.direct(from, ts, content);
            }
            None => {
                tracing::debug!("a message from a device of nobody");
                self.st.sessions.forget(&device);
            }
        }
    }

    pub(super) fn group_message(&mut self, msg: Tagged, ts: u64) {
        let gm = &msg.message;
        // the relay's name for them is their device
        let from = self.owner(&gm.sender);
        // that of a channel, perhaps
        let g = self.st.group_of_key(&gm.group).unwrap_or(gm.group);
        let group = self.st.groups.get(&g);
        let member = |p: &IdentityKey| group.is_some_and(|g| g.state.members.contains(p));
        let from = from.filter(member);
        let (from, result) = match from {
            Some(p) => (p, self.st.group_keys.decrypt(&self.id.public, &msg)),
            None => (gm.sender, Err(CryptoError::NoSession)),
        };
        match result {
            // read all the same: their key moves on with each message
            Ok(plain) if self.st.blocked.contains_key(&from) => {
                // what keeps the group working counts all the same
                if let Ok(c @ (GroupContent::Changed(_) | GroupContent::Voice(_))) = decode(&plain)
                {
                    self.group_content(g, from, ts, c, &gm.group);
                }
            }
            Ok(plain) => {
                if let Ok(content) = decode(&plain) {
                    if from != self.me() {
                        self.pass_on_group(g, &gm.sender, from, &content);
                    }
                    self.group_content(g, from, ts, content, &gm.group);
                }
            }
            Err(CryptoError::NoSession) => {
                // the sender key (or group invite) has not arrived yet
                for key in self.st.keep_for_later(PendingGroup { msg, ts }) {
                    self.unopened(self.st.group_of_key(&key).unwrap_or(key));
                }
            }
            Err(e) => tracing::debug!("group message rejected: {e}"),
        }
    }

    /// `from`, a member, says `content` in `g`: we do too, from another
    /// device. `key` is the name of the sender key it came under.
    pub(super) fn group_content(
        &mut self,
        g: GroupId,
        from: IdentityKey,
        ts: u64,
        content: GroupContent,
        key: &GroupId,
    ) {
        let conv = ConvId::Group(g);
        match content {
            GroupContent::Message { channel, message } => {
                self.said_in(g, channel, from, ts, (message, false), key);
            }
            GroupContent::Forwarded { channel, message } => {
                self.said_in(g, channel, from, ts, (message, true), key);
            }
            GroupContent::Change { id, change } => {
                if !self.takes(conv, from, 1.0, ts) {
                    return;
                }
                let m = self.st.history.get(&conv).into_iter().flatten();
                let channel = m.rev().find(|m| m.id == id).and_then(|m| m.channel.clone());
                let state = &self.st.groups[&g].state;
                let may = channel.is_some_and(|c| match change {
                    Change::Pin { .. } => state.writes(&from, &c),
                    _ => state.hears(&from, &c),
                });
                if may {
                    self.changed(conv, from, id, &change);
                }
            }
            GroupContent::Remove { ids } => {
                if self.takes(conv, from, 1.0, ts) {
                    self.messages_removed(g, from, &ids);
                }
            }
            // our devices tell each other otherwise
            _ if from == self.me() => {}
            GroupContent::Changed(delta) => {
                if delta.group == g {
                    self.group_delta(from, *delta);
                }
            }
            GroupContent::Member {
                name,
                picture,
                status,
                commands,
            } => {
                let person = Person {
                    name,
                    picture,
                    status,
                };
                self.is_called(from, g, person);
                if let Some(commands) = commands {
                    self.is_bot(from, commands);
                }
            }
            GroupContent::Status(status) => self.peer_status(from, status),
            GroupContent::Cards(cards) => self.cards(from, g, cards),
            GroupContent::Voice(room) => self.peer_presence(from, ts, g, room),
        }
    }

    fn said_in(
        &mut self,
        g: GroupId,
        channel: String,
        from: IdentityKey,
        ts: u64,
        (message, forwarded): (Message, bool),
        key: &GroupId,
    ) {
        let conv = ConvId::Group(g);
        let me = self.me();
        let state = &self.st.groups[&g].state;
        // one we do not know: it was removed, or we have yet to hear of it
        let open = || state.channels.iter().find(|c| c.read == Access::Everyone);
        let Some(channel) = state.channel(&channel).or_else(open) else {
            return;
        };
        // whoever wrote may not know yet that it is no longer for everyone,
        // but the key of a channel is for no other
        let sealed_for_it = *key == g || *key == state.key_of(channel);
        let channel = channel.name.clone();
        if !sealed_for_it || !state.hears(&me, &channel) {
            return;
        }
        if !state.writes(&from, &channel) {
            return self.may_not_write(conv, from, ts);
        }
        if from == me {
            self.said_elsewhere(conv, Some(channel), message, forwarded);
        } else {
            self.incoming(conv, Some(channel), from, ts, message, forwarded);
        }
    }

    pub(super) fn retry_pending_group(&mut self) {
        // one of them may change the group, and open others
        if self.retrying.is_some() {
            self.retrying = Some(true);
            return;
        }
        loop {
            self.retrying = Some(false);
            for (ts, gm) in self.st.take_openable() {
                self.group_message(gm, ts);
            }
            let pending: Vec<PendingGroup> = self.st.pending_group.drain(..).collect();
            for p in pending {
                self.group_message(p.msg, p.ts);
            }
            if self.retrying.take() != Some(true) {
                return;
            }
        }
    }

    pub(super) fn sender_key(&mut self, device: IdentityKey, d: &SenderKeyDistribution) {
        if !self.takes_key(&device, &d.group) {
            return;
        }
        self.st.group_keys.add(device, d);
        self.dirty = true;
        self.retry_pending_group();
    }

    /// `c` arrives from a device of `from`.
    pub(super) fn direct(&mut self, from: IdentityKey, ts: u64, c: DirectContent) {
        if from == self.me() || self.turn_away(from, &c) {
            return;
        }
        if self.st.ignores(&from, &c) {
            if !self.st.blocked.contains_key(&from) {
                self.turned_away();
            }
            return;
        }
        self.let_in();
        match c {
            DirectContent::Message(m) => {
                self.incoming(ConvId::Direct(from), None, from, ts, m, false);
            }
            DirectContent::Forwarded(m) => {
                self.incoming(ConvId::Direct(from), None, from, ts, m, true);
            }
            DirectContent::Change { id, change } => {
                let conv = ConvId::Direct(from);
                if self.takes(conv, from, 1.0, ts) {
                    self.changed(conv, from, id, &change);
                }
            }
            DirectContent::Profile {
                name,
                picture,
                status,
            } => self.peer_profile(from, &name, picture, status),
            DirectContent::Read { group, ids } => self.peer_read(from, group, &ids),
            DirectContent::Status(status) => self.peer_status(from, status),
            DirectContent::Member {
                group,
                name,
                picture,
                status,
                hello,
            } => {
                let person = Person {
                    name,
                    picture,
                    status,
                };
                self.member(from, group, person, hello)
            }
            DirectContent::Bot(commands) => self.peer_bot(from, commands),
            DirectContent::ToBot { group, content } => self.told_as_bot(from, ts, group, content),
            DirectContent::Act { group, on, act } => self.peer_acts(from, group, on, act),
            DirectContent::Wish { group, wish } => self.wished(from, ts, group, wish),
            DirectContent::Answer { on, answer } => self.bot_answers(from, on, answer),
            DirectContent::Devices => {} // the claim was enough
            DirectContent::Own(_) => {}  // it is not one of ours
            DirectContent::Restored => self.peer_restored(from),
            DirectContent::Lifetime(secs) => self.peer_lifetime(from, secs),
            DirectContent::GroupState(state) => self.group_state(from, state),
            DirectContent::GroupChanged(delta) => self.group_delta(from, delta),
            DirectContent::WhichGroup { group } => self.which_group(from, group),
            DirectContent::Cards { group, cards } => self.cards(from, group, cards),
            DirectContent::GroupLeave { group } => self.left_group(from, group),
            DirectContent::NotJoining { group } => self.not_joining(from, group),
            DirectContent::Join { group, link } => self.asked_to_join(from, group, link),
            DirectContent::JoinRefused { group } => self.join_refused(from, group),
            // that of a device: see [`Engine::said`]
            DirectContent::SenderKey(_) | DirectContent::Presence { .. } => {}
            DirectContent::CallInvite { call } => self.peer_calls(from, ts, call),
            DirectContent::CallCancel { call } => {
                if self.ringing.get(&call).is_some_and(|(f, _)| *f == from) {
                    self.stop_ringing(call, CallEnd::Missed);
                }
            }
            DirectContent::CallDecline { call } => self.peer_declines(from, call),
            DirectContent::CallKey { call, epoch, key } => {
                self.peer_media_key(from, call, epoch, &key)
            }
            DirectContent::VoicePresence { group, room } => {
                self.peer_presence(from, ts, group, room)
            }
            DirectContent::Expel { group, member, ban } => self.expelled(from, group, member, ban),
            DirectContent::Past { group, messages } => self.past(from, group, messages),
        }
    }
}
