//! What the user interface is shown of the state.

use super::moderation::NOBODY;
use super::*;

impl Engine {
    pub(super) fn contact_view(&self, id: &IdentityKey) -> Option<ContactView> {
        let c = self.st.contacts.get(id)?;
        Some(ContactView {
            id: *id,
            name: c.name.clone(),
            announced_name: c.announced.clone(),
            picture: c.picture.clone().filter(|_| c.accepted),
            status: c.status.clone().filter(|_| c.accepted),
            accepted: c.accepted,
            unread: c.unread,
            muted: self.tells(&ConvId::Direct(*id), &c.alerts) != Tell::All,
            alerts: c.alerts,
            pinned: c.pinned,
            lifetime: c.lifetime,
            left_out: self.left_out_of(&ConvId::Direct(*id)),
            calls: c.calls,
            verified: c.verified,
            bot: self.st.bots.get(id).cloned(),
        })
    }

    fn left_out_of(&self, conv: &ConvId) -> u32 {
        self.st.left_out.get(conv).copied().unwrap_or(0)
    }

    pub(super) fn group_view(&self, g: &GroupId) -> Option<GroupView> {
        let gr = self.st.groups.get(g)?;
        let me = self.me();
        // what we no longer read does not call us
        let unread = || (gr.unread.iter()).filter(|(c, _)| gr.state.hears(&me, c));
        Some(GroupView {
            id: *g,
            name: gr.state.name.clone(),
            picture: gr.state.picture.clone(),
            admins: gr.state.active().copied().collect(),
            by: gr.by,
            link: gr.state.link,
            people: gr.people.iter().map(|(p, who)| (*p, who.clone())).collect(),
            accepted: gr.accepted,
            members: gr.state.members.clone(),
            channels: (gr.state.channels.iter())
                .filter(|c| gr.state.hears(&me, &c.name))
                .map(|c| ChannelView {
                    name: c.name.clone(),
                    read: c.read.clone(),
                    write: c.write.clone(),
                    writable: gr.state.writes(&me, &c.name),
                })
                .collect(),
            roles: gr.state.roles.clone(),
            holders: gr.state.holders.clone(),
            banned: gr.state.banned.clone(),
            under_us: gr.state.moderated(&me),
            moderates: gr.state.moderates(&me, &NOBODY),
            past: gr.state.past,
            bots: (gr.state.bots.iter())
                .map(|b| BotView {
                    id: b.id,
                    reads_all: b.reads_all,
                    commands: self.st.bots.get(&b.id).cloned().unwrap_or_default(),
                })
                .collect(),
            unread: unread().map(|(_, n)| n).sum(),
            unread_in: unread()
                .filter(|(_, n)| **n > 0)
                .map(|(c, n)| (c.clone(), *n))
                .collect(),
            muted: self.tells(&ConvId::Group(*g), &gr.alerts) != Tell::All,
            alerts: gr.alerts,
            pinned: gr.pinned,
            lifetime: gr.state.lifetime,
            left_out: self.left_out_of(&ConvId::Group(*g)),
            rooms: (gr.state.rooms.iter())
                .filter(|r| gr.state.enters(&me, &r.name))
                .map(|r| RoomView {
                    name: r.name.clone(),
                    enter: r.enter.clone(),
                    people: self.in_voice(g, &r.name).into_iter().collect(),
                })
                .collect(),
        })
    }

    /// Who said they are in a voice room, and who the relay says is there
    /// while we are: someone may not say it, only to listen.
    pub(super) fn in_voice(&self, g: &GroupId, room: &str) -> BTreeSet<IdentityKey> {
        let here = self.call.as_ref().filter(|c| c.is_in(g));
        let ours = here.filter(|c| c.name.as_deref() == Some(room));
        let said = self.st.in_voice.get(g).into_iter().flatten();
        let said = said.filter(|(p, r)| {
            // the relay knows better where those we hear are
            *r == room && (ours.is_some() || here.is_none_or(|c| !c.in_room.contains(*p)))
        });
        let heard = ours.into_iter().flat_map(|c| &c.in_room);
        said.map(|(p, _)| p).chain(heard).copied().collect()
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            bot: self.st.bot.clone(),
            me: self.me(),
            own_devices: self.own_devices(),
            removed: self.st.removed,
            display_name: self.st.display_name.clone(),
            picture: self.st.picture.clone(),
            status: self.st.status.clone(),
            sharing: self.st.sharing,
            privacy: self.st.privacy,
            turned_away: self.people_away(),
            auto_lock: self.st.auto_lock,
            receipts: self.st.receipts,
            typing: self.st.typing,
            relay: self.st.relay.clone(),
            relay_names: self.st.relay_names.clone(),
            door: self.door(),
            voice: self.st.voice,
            loudness: self.st.loudness,
            push_to_talk: self.st.push_to_talk.clone(),
            background: self.st.background,
            backups: self.st.backups.clone(),
            updates: self.st.updates,
            graphics_card: self.st.graphics_card,
            screen_sound: self.st.screen_sound,
            link_previews: self.st.link_previews,
            file_scan: self.st.file_scan,
            appearance: self.st.appearance,
            proxy: self.st.proxy.clone(),
            picker: self.st.picker.clone(),
            preferences: self.st.preferences.clone(),
            language: self.st.language.clone(),
            devices: self.st.devices.clone(),
            alerts: self.st.alerts,
            volumes: self.st.volumes.iter().map(|(id, v)| (*id, *v)).collect(),
            passphrase: self.storage.sealer.has_passphrase(),
            contacts: self
                .st
                .contacts
                .keys()
                .filter_map(|k| self.contact_view(k))
                .collect(),
            groups: self
                .st
                .groups
                .keys()
                .filter_map(|g| self.group_view(g))
                .collect(),
            blocked: self.blocked(),
            drafts: self.st.drafts.clone().into_iter().collect(),
            history: self
                .st
                .history
                .iter()
                .map(|(c, h)| {
                    let older = h.len().saturating_sub(SNAPSHOT_HISTORY);
                    (*c, h.range(older..).cloned().collect())
                })
                .collect(),
        }
    }

    pub(super) fn emit_contact(&self, id: &IdentityKey) {
        if let Some(v) = self.contact_view(id) {
            self.emit(Event::Contact(v));
        }
    }

    pub(super) fn emit_group(&self, g: &GroupId) {
        if let Some(v) = self.group_view(g) {
            self.emit(Event::Group(v));
        }
    }

    pub(super) fn emit_call(&self) {
        let v = self.call.as_ref().map(|c| CallView {
            id: c.id,
            conv: c.conv,
            room: c.name.clone(),
            phase: c.phase.clone(),
            participants: c.in_room.iter().copied().collect(),
            connecting: (c.in_room.iter().copied())
                .filter(|who| !c.keyed.contains_key(who))
                .collect(),
            muted: c.muted,
            deafened: c.deafened,
            audio_error: c.audio_error.clone(),
            camera: self.video.on(Source::Camera),
            screen: self.video.on(Source::Screen),
            videos: (self.media.video.theirs().into_iter())
                .filter(|(who, ..)| c.keyed.contains_key(who))
                .map(|(who, source, stalled)| VideoView {
                    who,
                    source,
                    stalled,
                })
                .collect(),
            absence: self.absence.state,
            unheard: c.unheard.is_some(),
        });
        self.emit(Event::Call(v));
    }
}
