//! Sending: to each device of a person, or of the members of a group, once
//! their keys are known.

use super::*;

/// Sealed group messages kept for a member whose devices we do not know.
pub(super) const PENDING_ENVELOPES_MAX: usize = 1000;

/// With what a tag looks like, for what needs none ([`Tag`]).
fn untagged(to: impl IntoIterator<Item = IdentityKey>) -> Vec<(IdentityKey, Tag)> {
    to.into_iter().map(|d| (d, random())).collect()
}

impl Engine {
    pub(super) fn set_status(&mut self, conv: ConvId, id: MsgId, status: MessageStatus) {
        if let Some(m) = self.message(&conv, &id) {
            m.status = status;
        }
        self.emit(Event::MessageStatus { conv, id, status });
    }

    /// Send a sealed envelope to devices once the state it comes from is
    /// saved, and keep it until the relay has it.
    pub(super) fn enqueue(
        &mut self,
        to: Vec<IdentityKey>,
        payload: Vec<u8>,
        msg: Option<(ConvId, MsgId)>,
        ephemeral: bool,
    ) {
        self.enqueue_with(untagged(to), payload, msg, ephemeral, None, false);
    }

    pub(super) fn enqueue_with(
        &mut self,
        to: Vec<(IdentityKey, Tag)>,
        payload: Vec<u8>,
        msg: Option<(ConvId, MsgId)>,
        ephemeral: bool,
        handshake: Option<[u8; 32]>,
        rings: bool,
    ) {
        if !payload_fits(payload.len()) {
            self.error(text!("Message too large."));
            return;
        }
        for to in to.chunks(recipients_at_once(payload.len())) {
            let req = self.st.alloc_req();
            self.held.outbox.insert(req);
            self.st.outbox.push_back(OutboxItem {
                req,
                to: to.to_vec(),
                payload: payload.clone(),
                msg,
                created: now_millis(),
                ephemeral,
                handshake,
                sent: false,
                rings,
            });
        }
        self.dirty = true;
    }

    pub(super) fn send_direct(
        &mut self,
        peer: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if peer == self.me() || self.mirroring {
            return;
        }
        self.tell_sent(peer, &content);
        let devices = self.devices_of(&peer).to_vec();
        if devices.is_empty() {
            self.keep_waiting(peer, content, msg);
        } else {
            for d in devices {
                self.send_to_device(d, content.clone(), msg);
            }
        }
    }

    pub(super) fn send_to_device(
        &mut self,
        device: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if !self.st.sessions.has_session(&device) {
            self.keep_waiting(device, content, msg);
            return;
        }
        let ephemeral = is_ephemeral(&content);
        let rings = matches!(content, DirectContent::CallInvite { .. });
        let claim = self.claim_for(&device, ephemeral);
        let pass = self.pass_for(&device, ephemeral);
        let person = self.owner(&device);
        let person = person.and_then(|p| self.st.people.get(&p));
        let knows = person.map_or(0, |p| p.devices.version());
        let direct = Direct {
            claim,
            knows,
            pass,
            content,
        };
        let Ok(plain) = encode(&direct) else {
            return;
        };
        let handshake = self.st.sessions.handshake(&device).filter(|_| !ephemeral);
        let (turn, from) = (self.turn_of(&direct.content), self.st.outbox.len());
        match self.st.sessions.seal(&device, &plain) {
            Ok(sealed) => {
                self.enqueue_with(untagged([device]), sealed, msg, ephemeral, handshake, rings);
                self.takes_turn(from, turn);
                self.takes_step(from, &direct.content);
            }
            Err(e) => self.error(text!("Could not encrypt: %{error}", error = e)),
        }
    }

    /// Send `content` once the relay has given us the keys of `to`, a device
    /// or a person.
    fn keep_waiting(
        &mut self,
        to: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        let queue = self.st.pending_plain.entry(to).or_default();
        queue.push_back(PendingPlain {
            content,
            created: now_millis(),
            msg,
        });
        self.dirty = true;
        self.request_keys(to);
    }

    /// Say `content` to those who read `channel`.
    pub(super) fn group_send(
        &mut self,
        g: GroupId,
        channel: &str,
        content: GroupContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        let me = self.me();
        let Some(state) = self.st.groups.get(&g).map(|gr| &gr.state) else {
            return;
        };
        let Some(channel) = state.channel(channel) else {
            return;
        };
        let readers = state.readers(channel).filter(|m| *m != me).collect();
        self.seal_to(g, state.key_of(channel), readers, content, msg);
    }

    /// Take other keys in a group if someone who is out has its secret still.
    fn forget_leaked(&mut self, g: &GroupId) {
        let Some(gr) = self.st.groups.get_mut(g) else {
            return;
        };
        if gr.leaked.take() == Some(gr.state.secret) {
            for key in gr.state.keys() {
                self.st.own_keys.remove(&key);
            }
        }
    }

    /// Say `content` to these members of a group, who are to have our key of
    /// this name.
    pub(super) fn seal_to(
        &mut self,
        g: GroupId,
        key_name: GroupId,
        readers: Vec<IdentityKey>,
        content: GroupContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if self.mirroring {
            return;
        }
        let me = self.me();
        let Some(secret) = self.st.groups.get(&g).map(|gr| gr.state.secret) else {
            return;
        };
        self.forget_leaked(&g);
        let shown = self.heard_in(&g) && key_name != g;
        // each device, and who reads it: our other ones do as one more person
        let ours = self.other_devices();
        let mut devices: Vec<_> = ours.into_iter().map(|d| (d, me)).collect();
        // someone whose devices we do not know yet stands for them
        let mut unknown = Vec::new();
        // the user waits for what they wrote, not for the rest
        let told = msg.is_some().then(|| readers.clone());
        for m in readers {
            match self.devices_of(&m) {
                [] => unknown.push(m),
                d => devices.extend(d.iter().map(|d| (*d, m))),
            }
        }
        // a key that has served for all its messages makes way for another,
        // given to everyone as the first was
        let ended = |own: &OwnGroupKey| own.key.ended();
        if self.st.own_keys.get(&key_name).is_some_and(ended) {
            self.st.own_keys.remove(&key_name);
        }
        let own = self
            .st
            .own_keys
            .entry(key_name)
            .or_insert_with(|| OwnGroupKey {
                key: OwnSenderKey::generate(),
                sent_to: BTreeSet::new(),
                gone: false,
            });
        let first = own.sent_to.is_empty();
        let key = own.key.clone();
        let mut to = devices.clone();
        to.retain(|(d, _)| own.sent_to.insert(*d));
        let mut people = unknown.clone();
        people.retain(|p| own.sent_to.insert(*p));
        let theirs = to.iter().map(|(_, m)| *m).filter(|m| *m != me);
        let new: BTreeSet<_> = theirs.chain(people.iter().copied()).collect();
        let given =
            |reader: &IdentityKey| DirectContent::SenderKey(key.distribution(key_name, reader));
        for (d, reader) in to {
            self.send_to_device(d, given(&reader), None);
        }
        for p in people {
            self.send_direct(p, given(&p), None);
        }
        let says_who = matches!(content, GroupContent::Member { .. });
        if !new.is_empty() && !says_who && !shown {
            self.show_ourselves(g, key_name, new.into_iter().collect(), first);
        }
        let Ok(plain) = encode(&content) else { return };
        let own = self.st.own_keys.get_mut(&key_name).unwrap();
        // it has not ended: see above
        let Ok(gm) = own.key.encrypt(key_name, self.id.public, &plain) else {
            return;
        };
        let tagger = own.key.taggers(&gm);
        if devices.is_empty() && unknown.is_empty() {
            if let Some((conv, id)) = msg {
                self.set_status(conv, id, MessageStatus::Sent);
            }
            return;
        }
        let Ok(inner) = encode(&gm) else { return };
        let sealed = SharedSeal::group(&secret).seal(&inner);
        for p in unknown {
            let waiting = self.st.pending_envelopes.entry(p).or_default();
            waiting.push_back(PendingEnvelope {
                payload: sealed.clone(),
                tagger: tagger(&p),
                msg,
            });
            if waiting.len() > PENDING_ENVELOPES_MAX {
                waiting.pop_front();
                self.falls_behind(ConvId::Group(g));
            }
            self.dirty = true;
        }
        if !devices.is_empty() {
            let tagged = |(d, reader): &(_, _)| (*d, tagger(reader).tag(d));
            let to = devices.iter().map(tagged).collect();
            let brief = matches!(content, GroupContent::Voice(_));
            let from = self.st.outbox.len();
            self.enqueue_with(to, sealed, msg, brief, None, false);
            let large = self.st.groups.get(&g).is_some_and(|gr| gr.state.is_large());
            let turn = match content {
                GroupContent::Cards(_) => Turn::Names,
                // after the keys that open it
                _ if large => Turn::Crowd,
                _ => Turn::First,
            };
            self.takes_turn(from, turn);
        }
        if let Some(readers) = told {
            let all = readers.len();
            self.follow(g, GroupStep::GivingKeys, readers, all);
        }
    }
}
