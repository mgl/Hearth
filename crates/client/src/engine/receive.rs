//! Receiving: what the relay delivers is opened, traced back to a person, and
//! handed to what it is about.

use super::*;

pub(super) const PENDING_GROUP_MAX: usize = 1000;

impl Engine {
    /// A sealed envelope from the relay, which does not say who sent it nor
    /// whether it is a group message: a group of ours, by its hint, or else
    /// a direct message to us.
    pub(super) fn deliver(&mut self, ts: u64, payload: Vec<u8>) {
        if let Some(gm) = self.st.open_group(&payload) {
            self.group_message(gm, ts);
            return;
        }
        if self.answered(&payload) {
            return;
        }
        match open_direct(&self.id, &payload) {
            Ok(opened) => self.open_session(ts, opened),
            // or a group whose invite has not arrived yet
            Err(_) => {
                self.st.keep_sealed(PendingSealed { ts, payload });
                self.dirty = true;
            }
        }
    }

    fn open_session(&mut self, ts: u64, opened: Opened) {
        let device = opened.sender;
        let Ok(dm) = decode::<DirectMessage>(&opened.inner) else {
            return;
        };
        match self
            .st
            .sessions
            .decrypt(&self.id, &mut self.st.prekeys, &device, &dm)
        {
            Ok(plain) => {
                if let Ok(Direct {
                    claim,
                    knows,
                    content,
                }) = decode(&plain)
                {
                    match self.speaker(&device, claim) {
                        // each device writes in groups with its own key
                        Some(_) if let DirectContent::SenderKey(d) = &content => {
                            self.sender_key(device, d);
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
                        None => tracing::debug!("a device of nobody: {}", short(&device)),
                    }
                }
            }
            Err(CryptoError::Duplicate) => {}
            Err(e) => {
                tracing::debug!("undecryptable direct message from {}: {e}", short(&device))
            }
        }
    }

    pub(super) fn group_message(&mut self, gm: GroupMessage, ts: u64) {
        // the relay's name for them is their device
        let from = self.owner(&gm.sender);
        let group = self.st.groups.get(&gm.group);
        let member = |p: &IdentityKey| group.is_some_and(|g| g.state.members.contains(p));
        let from = from.filter(member);
        let (from, result) = match from {
            Some(p) => (p, self.st.group_keys.decrypt(&gm)),
            None => (gm.sender, Err(CryptoError::NoSession)),
        };
        match result {
            // read all the same: their key moves on with each message
            Ok(_) if self.st.blocked.contains_key(&from) => {}
            Ok(plain) => {
                if let Ok(content) = decode(&plain) {
                    if from != self.me() {
                        self.pass_on_group(gm.group, &gm.sender, from, &content);
                    }
                    self.group_content(gm.group, from, ts, content);
                }
            }
            Err(CryptoError::NoSession) => {
                // the sender key (or group invite) has not arrived yet
                self.st
                    .pending_group
                    .push_back(PendingGroup { msg: gm, ts });
                while self.st.pending_group.len() > PENDING_GROUP_MAX {
                    self.st.pending_group.pop_front();
                }
            }
            Err(e) => tracing::debug!("group message rejected: {e}"),
        }
    }

    /// `from`, a member, says `content` in `g`: we do too, from another
    /// device.
    pub(super) fn group_content(
        &mut self,
        g: GroupId,
        from: IdentityKey,
        ts: u64,
        content: GroupContent,
    ) {
        let conv = ConvId::Group(g);
        match content {
            GroupContent::Message { channel, message } => {
                let channels = &self.st.groups[&g].state.channels;
                let there = channels.contains(&channel);
                let channel = there.then_some(channel);
                let channel = channel.unwrap_or_else(|| channels[0].clone());
                if from == self.me() {
                    self.said_elsewhere(conv, Some(channel), message);
                } else {
                    self.incoming(conv, Some(channel), from, ts, message);
                }
            }
            GroupContent::Change { id, change } => {
                self.changed(conv, from, id, &change);
            }
        }
    }

    pub(super) fn retry_pending_group(&mut self) {
        for (ts, gm) in self.st.take_openable() {
            self.group_message(gm, ts);
        }
        let pending: Vec<PendingGroup> = self.st.pending_group.drain(..).collect();
        for p in pending {
            self.group_message(p.msg, p.ts);
        }
    }

    pub(super) fn sender_key(&mut self, device: IdentityKey, d: &SenderKeyDistribution) {
        self.st.group_keys.add(device, d);
        self.dirty = true;
        self.retry_pending_group();
    }

    /// `c` arrives from a device of `from`.
    pub(super) fn direct(&mut self, from: IdentityKey, ts: u64, c: DirectContent) {
        if from == self.me() || self.st.ignores(&from, &c) {
            return;
        }
        match c {
            DirectContent::Message(m) => self.incoming(ConvId::Direct(from), None, from, ts, m),
            DirectContent::Change { id, change } => {
                self.changed(ConvId::Direct(from), from, id, &change);
            }
            DirectContent::Profile { name, picture } => self.peer_profile(from, &name, picture),
            DirectContent::Member {
                group,
                name,
                picture,
                hello,
            } => self.member(from, group, Person { name, picture }, hello),
            DirectContent::Devices => {} // the claim was enough
            DirectContent::Own(_) => {}  // it is not one of ours
            DirectContent::Restored => self.peer_restored(from),
            DirectContent::Lifetime(secs) => self.peer_lifetime(from, secs),
            DirectContent::GroupState(state) => self.group_state(from, state),
            DirectContent::GroupLeave { group } => self.left_group(from, group),
            DirectContent::Join { group, link } => self.asked_to_join(from, group, link),
            DirectContent::JoinRefused { group } => self.join_refused(from, group),
            // that of a device: see [`Engine::open_session`]
            DirectContent::SenderKey(_) => {}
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
            DirectContent::VoicePresence { group, joined } => {
                self.peer_presence(from, group, joined)
            }
        }
    }
}
