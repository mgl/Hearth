//! People: our contacts, those we block, and what we tell them of us.

use super::status::clean_status;
use super::*;

impl Engine {
    pub(super) fn ensure_contact(&mut self, id: IdentityKey, accepted: bool) {
        if id == self.me() {
            return;
        }
        let c = self.st.contacts.entry(id).or_insert_with(|| Contact {
            name: short(&id),
            announced: None,
            picture: None,
            status: None,
            accepted,
            unread: 0,
            alerts: ConvAlerts::default(),
            pinned: false,
            lifetime: None,
            calls: false,
            profile_sent: false,
            verified: false,
        });
        c.accepted |= accepted;
        self.dirty = true;
        if accepted {
            self.unblock(&id);
        }
    }

    pub(super) fn set_verified(&mut self, id: IdentityKey, on: bool) {
        let Some(c) = self.st.contacts.get_mut(&id).filter(|c| c.accepted) else {
            return;
        };
        c.verified = on;
        // the user knows who it is
        if let Some(name) = c.name.strip_suffix(DOUBT).filter(|_| on) {
            c.name = name.into();
        }
        self.dirty = true;
        self.emit_contact(&id);
    }

    pub(super) fn set_preferences(&mut self, mut p: Preferences) {
        let (least, most) = Preferences::HISTORY.into_inner();
        p.history = p.history.clamp(least, most);
        let (most, mut kept) = (Preferences::SHORTCUTS, 0);
        p.shortcuts.retain(|name, keys| {
            kept += 1;
            kept <= most && name.len() <= most && keys.len() <= most
        });
        self.media.video.set_most(p.video.most());
        self.st.preferences = p;
        self.present();
        self.dirty = true;
        for conv in self.st.trim_history() {
            let messages = self.st.history.get(&conv).into_iter().flatten();
            let messages = messages.cloned().collect();
            self.emit(Event::History { conv, messages });
        }
    }

    pub(super) fn remove_contact(&mut self, id: IdentityKey) {
        self.st.contacts.remove(&id);
        self.forget(&ConvId::Direct(id));
        self.drop_waiting(&id);
        self.dirty = true;
        self.emit(Event::ContactRemoved(id));
    }

    pub(super) fn block(&mut self, id: IdentityKey) {
        if id == self.me() || self.st.blocked.contains_key(&id) {
            return;
        }
        let contact = self.st.contacts.get(&id);
        let name = contact.map_or_else(|| short(&id), |c| c.name.clone());
        self.st.blocked.insert(id, name);
        self.remove_contact(id);
        self.forget_presence(&id);
        // in a group's voice channel, their next keys are dropped
        self.media.receiver.lock().remove_sender(&id);
        if let Some(c) = self.call.as_mut() {
            c.early.remove(&id);
        }
        if self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Direct(id))
        {
            self.leave_call();
        }
        for (call, _) in self.ringing.extract_if(|_, (from, _)| *from == id) {
            let _ = self.events.try_send(Event::IncomingCallCancelled { call });
        }
        let invitations: Vec<GroupId> = self
            .st
            .groups
            .iter()
            .filter(|(_, g)| !g.accepted && g.by == id)
            .map(|(g, _)| *g)
            .collect();
        for g in invitations {
            self.drop_group(&g);
        }
        self.new_pass();
        self.emit_blocked();
    }

    pub(super) fn unblock(&mut self, id: &IdentityKey) {
        if self.st.blocked.remove(id).is_some() {
            self.dirty = true;
            self.emit_blocked();
        }
    }

    pub(super) fn blocked(&self) -> Vec<(IdentityKey, String)> {
        let all = self.st.blocked.iter();
        all.map(|(id, name)| (*id, name.clone())).collect()
    }

    fn emit_blocked(&self) {
        self.emit(Event::Blocked(self.blocked()));
    }

    pub(super) fn send_profile_if_needed(&mut self, peer: IdentityKey) {
        let (name, picture) = (self.st.display_name.clone(), self.st.picture.clone());
        let status = self.st.status.clone();
        if !name.is_empty()
            && let Some(c) = self.st.contacts.get_mut(&peer)
            && c.accepted
            && !c.profile_sent
        {
            c.profile_sent = true;
            let profile = DirectContent::Profile {
                name,
                picture,
                status,
            };
            self.send_direct(peer, profile, None);
            self.tell_bot(peer);
        }
    }

    /// Our name or picture is another: tell our contacts and our groups.
    pub(super) fn profile_changed(&mut self) {
        self.dirty = true;
        let contacts = self.st.contacts.iter_mut().filter(|(_, c)| c.accepted);
        let peers: Vec<IdentityKey> = contacts
            .map(|(id, c)| {
                c.profile_sent = false;
                *id
            })
            .collect();
        for p in peers {
            self.send_profile_if_needed(p);
        }
        let groups = self.st.groups.iter().filter(|(_, g)| g.accepted);
        let (large, small): (Vec<_>, Vec<_>) = groups.partition(|(_, gr)| gr.state.is_large());
        let large: Vec<_> = large.into_iter().map(|(g, _)| *g).collect();
        let small = small.into_iter();
        let members = small.flat_map(|(g, gr)| gr.state.members.iter().map(|m| (*m, *g)));
        for (m, g) in members.collect::<Vec<_>>() {
            self.tell_member(m, g, false);
        }
        for g in large {
            self.tell_crowd(&g, false);
        }
        self.emit(Event::Profile {
            display_name: self.st.display_name.clone(),
            picture: self.st.picture.clone(),
        });
    }

    pub(super) fn add_contact(&mut self, id: IdentityKey, name: &str) {
        if id == self.me() {
            self.error(text!("That is your own ID."));
            return;
        }
        self.ensure_contact(id, true);
        self.name_contact(&id, name);
        self.send_profile_if_needed(id);
        self.emit_contact(&id);
    }

    pub(super) fn rename_contact(&mut self, id: IdentityKey, name: &str) {
        self.name_contact(&id, name);
        self.emit_contact(&id);
    }

    /// Give a contact a name, unless it is empty.
    fn name_contact(&mut self, id: &IdentityKey, name: &str) {
        let name = clean_name(name);
        if let Some(c) = self.st.contacts.get_mut(id)
            && !name.is_empty()
        {
            c.name = name;
            self.dirty = true;
        }
    }

    /// Someone tells how they are called, and gives their picture.
    pub(super) fn peer_profile(
        &mut self,
        from: IdentityKey,
        name: &str,
        picture: Option<Arc<Vec<u8>>>,
        status: Option<Status>,
    ) {
        self.ensure_contact(from, false);
        let name = clean_name(name);
        if let Some(c) = self.st.contacts.get_mut(&from) {
            // once: they cannot then take the name of someone else
            if c.name == short(&from) && !name.is_empty() {
                c.name = match c.verified {
                    true => name.clone(),
                    false => doubted(&name),
                };
            }
            if c.announced.is_none() {
                // they may have turned ours away until they added us
                c.profile_sent = false;
            }
            c.announced = (!name.is_empty()).then_some(name);
            c.picture = picture.filter(|p| is_picture(p));
            c.status = clean_status(status, now_millis());
        }
        self.send_profile_if_needed(from);
        self.emit_contact(&from);
    }

    /// Accept a stranger, or the group we were invited to.
    pub(super) fn accept(&mut self, conv: ConvId) {
        match conv {
            ConvId::Direct(id) => {
                if self.st.contacts.contains_key(&id) {
                    self.ensure_contact(id, true);
                    self.send_profile_if_needed(id);
                    self.emit_contact(&id);
                }
            }
            ConvId::Group(g) => {
                if let Some(gr) = self.st.groups.get_mut(&g) {
                    gr.accepted = true;
                    self.dirty = true;
                    self.emit_group(&g);
                    self.introduce(&g);
                }
            }
        }
    }

    pub(super) fn set_picture(&mut self, p: Option<Vec<u8>>) {
        if p.as_ref().is_some_and(|p| !is_picture(p)) {
            self.error(text!("This picture cannot be used."));
            return;
        }
        self.st.picture = p.map(Arc::new);
        self.profile_changed();
    }
}
