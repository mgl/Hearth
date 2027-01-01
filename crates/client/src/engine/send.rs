//! Sending: to each device of a person, or of the members of a group, once
//! their keys are known.

use super::*;

/// Sealed group messages kept for a member whose devices we do not know.
pub(super) const PENDING_ENVELOPES_MAX: usize = 1000;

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
        self.enqueue_with(to, payload, msg, ephemeral, None, false);
    }

    fn enqueue_with(
        &mut self,
        to: Vec<IdentityKey>,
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
        for to in to.chunks(MAX_RECIPIENTS) {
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
        match self.st.sessions.seal(&device, &plain) {
            Ok(sealed) => self.enqueue_with(vec![device], sealed, msg, ephemeral, handshake, rings),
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
        if self.mirroring {
            return;
        }
        let me = self.me();
        let Some(state) = self.st.groups.get(&g).map(|gr| &gr.state) else {
            return;
        };
        let Some(key_name) = state.channel(channel).map(|c| state.key_of(c)) else {
            return;
        };
        let secret = state.secret;
        let members = state.members.iter().copied();
        let mut readers: Vec<_> = members
            .filter(|m| *m != me && state.reads(m, channel))
            .collect();
        // who reads it: our other devices do as one more person
        let mut devices = self.other_devices();
        let several = !devices.is_empty();
        // someone whose devices we do not know yet stands for them
        let mut unknown = Vec::new();
        let mut to: Vec<_> = devices.iter().map(|d| (*d, me)).collect();
        for m in &readers {
            match self.devices_of(m) {
                [] => unknown.push(*m),
                d => {
                    devices.extend_from_slice(d);
                    to.extend(d.iter().map(|d| (*d, *m)));
                }
            }
        }
        if several {
            readers.push(me);
        }
        let own = self
            .st
            .own_keys
            .entry(key_name)
            .or_insert_with(|| OwnGroupKey {
                key: OwnSenderKey::generate(),
                sent_to: BTreeSet::new(),
            });
        let key = own.key.clone();
        to.retain(|(d, _)| own.sent_to.insert(*d));
        let mut people = unknown.clone();
        people.retain(|p| own.sent_to.insert(*p));
        let given =
            |reader: &IdentityKey| DirectContent::SenderKey(key.distribution(key_name, reader));
        for (d, reader) in to {
            self.send_to_device(d, given(&reader), None);
        }
        for p in people {
            self.send_direct(p, given(&p), None);
        }
        let Ok(plain) = encode(&content) else { return };
        let own = self.st.own_keys.get_mut(&key_name).unwrap();
        let gm = own.key.encrypt(key_name, self.id.public, &readers, &plain);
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
                msg,
            });
            if waiting.len() > PENDING_ENVELOPES_MAX {
                waiting.pop_front();
                self.falls_behind(ConvId::Group(g));
            }
            self.dirty = true;
        }
        if !devices.is_empty() {
            self.enqueue(devices, sealed, msg, false);
        }
    }
}
