//! Sending: to each device of a person, or of the members of a group, once
//! their keys are known.

use super::*;

/// Sealed group messages kept for a member whose devices we do not know.
pub(super) const PENDING_ENVELOPES_MAX: usize = 1000;

impl Engine {
    pub(super) fn set_status(&mut self, conv: ConvId, id: MsgId, status: MessageStatus) {
        if let Some(h) = self.st.history.get_mut(&conv)
            && let Some(m) = h.iter_mut().rev().find(|m| m.id == id)
        {
            m.status = status;
        }
        self.emit(Event::MessageStatus { conv, id, status });
    }

    /// Send a sealed envelope to devices, and keep it until the relay has it.
    pub(super) fn enqueue(
        &mut self,
        to: Vec<IdentityKey>,
        payload: Vec<u8>,
        msg: Option<(ConvId, MsgId)>,
        ephemeral: bool,
    ) {
        if !payload_fits(payload.len()) {
            self.error("Message too large.");
            return;
        }
        for to in to.chunks(MAX_RECIPIENTS) {
            let req = self.st.alloc_req();
            let sent = self.anon.send(ClientMsg::Send {
                req,
                to: to.to_vec(),
                payload: payload.clone(),
            });
            self.st.outbox.push_back(OutboxItem {
                req,
                to: to.to_vec(),
                payload: payload.clone(),
                msg,
                created: now_millis(),
                ephemeral,
                sent,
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
        let claim = self.claim_for(&device, ephemeral);
        let person = self.owner(&device);
        let person = person.and_then(|p| self.st.people.get(&p));
        let knows = person.map_or(0, |p| p.devices.version());
        let direct = Direct {
            claim,
            knows,
            content,
        };
        let Ok(plain) = encode(&direct) else {
            return;
        };
        match self.seal_direct(&device, &plain) {
            Ok(sealed) => self.enqueue(vec![device], sealed, msg, ephemeral),
            Err(e) => self.error(format!("Could not encrypt: {e}")),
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

    /// Encrypt for the session with `peer`, then seal to `peer`.
    pub(super) fn seal_direct(
        &mut self,
        peer: &IdentityKey,
        plain: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let dm = self.st.sessions.encrypt(peer, plain)?;
        let x = self
            .st
            .sessions
            .peer_x(peer)
            .ok_or(CryptoError::NoSession)?;
        let inner = encode(&dm).map_err(|_| CryptoError::Internal)?;
        seal_direct(&self.id, &x, &inner)
    }

    pub(super) fn group_send(
        &mut self,
        g: GroupId,
        content: GroupContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if self.mirroring {
            return;
        }
        let me = self.me();
        let Some((members, secret)) = self
            .st
            .groups
            .get(&g)
            .map(|gr| (gr.state.members.clone(), gr.state.secret))
        else {
            return;
        };
        let others: Vec<IdentityKey> = members.into_iter().filter(|m| *m != me).collect();
        // someone whose devices we do not know yet stands for them
        let (mut devices, mut unknown) = (self.other_devices(), Vec::new());
        for m in &others {
            match self.devices_of(m) {
                [] => unknown.push(*m),
                d => devices.extend_from_slice(d),
            }
        }
        let own = self.st.own_keys.entry(g).or_insert_with(|| OwnGroupKey {
            key: OwnSenderKey::generate(),
            sent_to: BTreeSet::new(),
        });
        let dist = own.key.distribution(g);
        let missing = |to: &IdentityKey| !own.sent_to.contains(to);
        let new: Vec<_> = devices.iter().copied().filter(missing).collect();
        let new_people: Vec<_> = unknown.iter().copied().filter(missing).collect();
        own.sent_to.extend(new.iter().chain(&new_people));
        for d in new {
            self.send_to_device(d, DirectContent::SenderKey(dist.clone()), None);
        }
        for p in new_people {
            self.send_direct(p, DirectContent::SenderKey(dist.clone()), None);
        }
        let Ok(plain) = encode(&content) else { return };
        let own = self.st.own_keys.get_mut(&g).unwrap();
        let gm = own.key.encrypt(g, self.id.public, &plain);
        if devices.is_empty() && unknown.is_empty() {
            if let Some((conv, id)) = msg {
                self.set_status(conv, id, MessageStatus::Sent);
            }
            return;
        }
        let Ok(inner) = encode(&gm) else { return };
        let sealed = GroupSeal::new(&secret).seal(&inner);
        for p in unknown {
            let waiting = self.st.pending_envelopes.entry(p).or_default();
            waiting.push_back(PendingEnvelope {
                payload: sealed.clone(),
                msg,
            });
            if waiting.len() > PENDING_ENVELOPES_MAX {
                waiting.pop_front();
            }
            self.dirty = true;
        }
        if !devices.is_empty() {
            self.enqueue(devices, sealed, msg, false);
        }
    }
}
