//! Groups: what their administrators change, who joins and who leaves.

use super::*;
use crate::content::MAX_GONE;
use crate::delta::GroupDelta;
use crate::group::{GroupEdit, Person};
use crate::picture::is_picture;

/// How far ahead of our clock the number of a change may be. The numbers are
/// small, but for a profile back from a backup, which counts from the time it
/// is ([`Engine::tell_restored`]).
const CHANGES_AHEAD: u64 = 24 * 3600 * 1000;
/// People a group ever had for administrators, at most.
const MAX_ADMINS: usize = 1024;

impl Engine {
    pub(super) fn create_group(&mut self, name: &str, members: Vec<IdentityKey>) {
        let me = self.me();
        let mut all: Vec<IdentityKey> = vec![me];
        for m in members {
            if !all.contains(&m) {
                all.push(m);
            }
        }
        self.members_left_out(all.len());
        all.truncate(MAX_MEMBERS);
        let mut name = clean(name, MAX_GROUP_NAME, false);
        if name.is_empty() {
            name = "Group".into();
        }
        let mut state = GroupState::new(name, me, all);
        let bots = state
            .members
            .iter()
            .filter(|m| self.st.bots.contains_key(*m));
        state.bots = bots.map(|m| BotAccess::limited(*m)).collect();
        let g = state.id;
        self.tell_own(&Own::Group(state.clone()));
        self.tell_members(&state, &state.members);
        let invited: Vec<_> = state
            .members
            .iter()
            .filter(|m| **m != me)
            .copied()
            .collect();
        self.st.groups.insert(g, Group::new(state, me, true));
        self.dirty = true;
        self.emit_group(&g);
        let all = invited.len();
        self.follow(g, GroupStep::Inviting, invited, all);
    }

    /// Change a group we administer and tell its members, unless there is
    /// nothing to change. Whether it did.
    pub(super) fn edit_group(&mut self, g: GroupId, edit: GroupEdit) -> bool {
        let me = self.me();
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return false;
        };
        if gr.state.rank(&me).is_none() {
            self.error(text!("Only an administrator can change the group."));
            return false;
        }
        let before = gr.state.clone();
        if !gr.edit(&me, edit.clone()) {
            if gr.no_room_for(&me, &edit) {
                self.error(text!(
                    "This group is full: remove roles, channels or bans to make room."
                ));
            }
            return false;
        }
        self.group_changed(&g, &before);
        self.broadcast_group(&g, &before);
        true
    }

    /// Tell our other devices and the members of a group that was `before`
    /// what it is now.
    pub(super) fn broadcast_group(&mut self, g: &GroupId, before: &GroupState) {
        let Some(state) = self.st.groups.get(g).map(|gr| gr.state.clone()) else {
            return;
        };
        self.tell_own(&Own::Group(state.clone()));
        self.tell_change(before, &state);
    }

    /// Give `to` the whole of a group.
    pub(super) fn tell_members<'a>(
        &mut self,
        state: &GroupState,
        to: impl IntoIterator<Item = &'a IdentityKey>,
    ) {
        for m in to {
            self.send_direct(*m, DirectContent::GroupState(state.clone()), None);
        }
    }

    /// See to what follows from a change of a group that was `before`.
    fn group_changed(&mut self, g: &GroupId, before: &GroupState) {
        let Some(gr) = self.st.groups.get(g) else {
            return;
        };
        let rekeyed = gr.state.secret != before.secret;
        let now: HashSet<_> = gr.state.members.iter().collect();
        let there = |m: &&IdentityKey| !now.contains(m);
        let gone: Vec<_> = before.members.iter().filter(there).copied().collect();
        for m in &gone {
            self.member_left(g, m, before, rekeyed);
        }
        self.forget_channel_keys(g, before);
        self.forget_keys_of_gone(g);
        let state = &self.st.groups[g].state;
        if state.era != before.era {
            for key in state.keys() {
                self.st.own_keys.remove(&key);
            }
        }
        self.forget_wishes(g);
        self.sort_out_call(g);
        self.bots_changed(g, before);
        if rekeyed {
            self.follow_group_call(*g);
        }
        self.forget_channels(g);
        self.dirty = true;
        self.emit_group(g);
    }

    /// Whoever no longer reads a channel has our key of it: take another.
    fn forget_channel_keys(&mut self, g: &GroupId, before: &GroupState) {
        let now = self.st.groups[g].state.clone();
        let there = now.keys();
        let members: HashSet<_> = now.members.iter().copied().collect();
        // the same for all the channels of one key
        let mut seen = BTreeSet::new();
        for c in &before.channels {
            let key = before.key_of(c);
            if !seen.insert(key) {
                continue;
            }
            let Some(channel) = now.channels.iter().find(|c| now.key_of(c) == key) else {
                if !there.contains(&key) {
                    self.st.forget_keys(&key);
                }
                continue;
            };
            let readers: HashSet<_> = now.readers(channel).collect();
            // who left is seen to otherwise ([`Engine::member_left`])
            let out = |m: &IdentityKey| members.contains(m) && !readers.contains(m);
            if before.readers(c).any(|m| out(&m)) {
                self.st.own_keys.remove(&key);
            }
        }
    }

    /// Whoever left has the keys that we gave them, and lacks only the secret
    /// of the group: take other keys where a member who has that secret does
    /// not read what they seal, now or when such a member comes.
    fn forget_keys_of_gone(&mut self, g: &GroupId) {
        let state = &self.st.groups[g].state;
        for key in state.keys() {
            let kept = self.st.own_keys.get(&key).is_some_and(|own| own.gone);
            if kept && !state.all_read(&key) {
                self.st.own_keys.remove(&key);
            }
        }
    }

    pub(super) fn rename_group(&mut self, g: GroupId, name: &str) {
        self.edit_group(g, GroupEdit::Rename(clean(name, MAX_GROUP_NAME, false)));
    }

    pub(super) fn set_group_picture(&mut self, g: GroupId, picture: Option<Vec<u8>>) {
        if picture.as_ref().is_some_and(|p| !is_picture(p)) {
            self.error(text!("This picture cannot be used."));
            return;
        }
        self.edit_group(g, GroupEdit::Picture(picture.map(Arc::new)));
    }

    /// Whether we administer `g` and it has `max` of these already.
    fn has_all(&self, g: &GroupId, max: usize, count: impl Fn(&GroupState) -> usize) -> bool {
        let state = self.st.groups.get(g).map(|gr| &gr.state);
        state.is_some_and(|s| s.rank(&self.me()).is_some() && count(s) >= max)
    }

    pub(super) fn add_channel(&mut self, g: GroupId, name: &str) {
        let name = clean(name, MAX_CHANNEL_NAME, false);
        let name = name.to_lowercase().replace(' ', "-");
        if self.has_all(&g, MAX_CHANNELS, |s| s.channels.len()) {
            self.error(text!(
                "A group has at most %{max} channels.",
                max = MAX_CHANNELS
            ));
            return;
        }
        self.edit_group(g, GroupEdit::AddChannel(name));
    }

    pub(super) fn set_channel(&mut self, g: GroupId, channel: Channel) {
        let open = |c: &Channel| c.name != channel.name && c.read == Access::Everyone;
        let state = self.st.groups.get(&g).map(|gr| &gr.state);
        let last = state.is_some_and(|s| !s.channels.iter().any(open));
        if last && channel.read != Access::Everyone {
            self.error(text!("A group keeps one channel that everyone reads."));
            return;
        }
        self.edit_group(g, GroupEdit::SetChannel(channel));
    }

    pub(super) fn add_room(&mut self, g: GroupId, name: &str) {
        let name = clean(name, MAX_CHANNEL_NAME, false);
        if self.has_all(&g, MAX_ROOMS, |s| s.rooms.len()) {
            self.error(text!(
                "A group has at most %{max} voice rooms.",
                max = MAX_ROOMS
            ));
            return;
        }
        self.edit_group(g, GroupEdit::AddRoom(name));
    }

    pub(super) fn set_role(&mut self, g: GroupId, id: Option<RoleId>, role: Role) {
        if id.is_none() && self.has_all(&g, MAX_ROLES, |s| s.roles.len()) {
            self.error(text!("A group has at most %{max} roles.", max = MAX_ROLES));
            return;
        }
        // short, since each member has theirs in the state; and nobody's yet
        let free = || {
            let state = self.st.groups.get(&g).map(|gr| &gr.state);
            let taken = |id: &RoleId| state.is_some_and(|s| s.roles.iter().any(|r| r.id == *id));
            let mut ids = std::iter::repeat_with(|| u16::from_be_bytes(random()).into());
            ids.find(|id| !taken(id)).expect("fewer roles than ids")
        };
        let role = Role {
            id: id.unwrap_or_else(free),
            name: clean(&role.name, MAX_ROLE_NAME, false),
            color: role.color % ROLE_COLORS,
            by_bots: role.by_bots && !role.moderates,
            ..role
        };
        self.edit_group(g, GroupEdit::SetRole(role));
    }

    pub(super) fn add_members(&mut self, g: GroupId, new: Vec<IdentityKey>) {
        let me = self.me();
        let gr = self.st.groups.get(&g);
        if let Some(gr) = gr.filter(|gr| gr.state.rank(&me).is_some()) {
            let there: HashSet<_> = gr.state.members.iter().chain(&new).collect();
            self.members_left_out(there.len());
            if new.iter().any(|m| gr.state.banned.contains(m)) {
                self.error(text!(
                    "Someone banned from the group is left out: lift the ban first."
                ));
            }
        }
        self.let_in_group(g, new);
    }

    /// Whether some of `new` are in the group now.
    fn let_in_group(&mut self, g: GroupId, new: Vec<IdentityKey>) -> bool {
        let before = self.st.groups.get(&g).map(|gr| gr.state.members.clone());
        let bot = |m: &IdentityKey| self.st.bots.contains_key(m);
        let (bots, people): (Vec<_>, Vec<_>) = new.into_iter().partition(bot);
        let people = self.edit_group(g, GroupEdit::Add(people));
        let bots = !bots.is_empty() && self.edit_group(g, GroupEdit::AddBots(bots));
        if !people && !bots {
            return false;
        }
        let members = self.st.groups[&g].state.members.iter();
        let joined = members.filter(|m| !before.iter().flatten().any(|b| b == *m));
        for m in joined.copied().collect::<Vec<_>>() {
            self.give_past(&g, m);
        }
        true
    }

    pub(super) fn set_group_admin(&mut self, g: GroupId, member: IdentityKey, on: bool) {
        self.edit_group(g, GroupEdit::Admin { member, on });
    }

    pub(super) fn remove_member(&mut self, g: GroupId, member: IdentityKey) {
        let me = self.me();
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        if !gr.state.moderates(&me, &member) {
            self.error(text!(
                "Only an administrator named before them can remove them."
            ));
            return;
        }
        if gr.state.rank(&me).is_none() {
            return self.expel(g, member, false);
        }
        if self.edit_group(g, GroupEdit::Remove(member)) {
            self.tell_removed(&g, member);
        }
    }

    pub(super) fn tell_removed(&mut self, g: &GroupId, member: IdentityKey) {
        if let Some(gr) = self.st.groups.get(g) {
            let told = gr.state.for_removed();
            self.send_direct(member, DirectContent::GroupState(told), None);
        }
    }

    /// Forget the messages of the channels a group no longer has.
    fn forget_channels(&mut self, g: &GroupId) {
        let conv = ConvId::Group(*g);
        let Some(gr) = self.st.groups.get_mut(g) else {
            return;
        };
        let there = |c: &String| gr.state.channel(c).is_some();
        gr.unread.retain(|c, _| there(c));
        let Some(h) = self.st.history.get(&conv) else {
            return;
        };
        let gone = h.iter().filter(|m| !m.channel.iter().all(there));
        for id in gone.map(|m| m.id).collect::<Vec<_>>() {
            self.delete(conv, id);
        }
    }

    pub(super) fn leave_group(&mut self, g: GroupId) {
        let me = self.me();
        let conv = ConvId::Group(g);
        if self.call.as_ref().is_some_and(|c| c.conv == conv) {
            self.leave_call();
        }
        if let Some(gr) = self.st.groups.get_mut(&g) {
            let before = gr.state.clone();
            let s = &gr.state;
            // the last administrator names another first, and an
            // administrator gives the role up: nobody does it for them
            let runs = s.rank(&me).is_some();
            let alone = runs && s.active().count() == 1;
            let next = s.heir(&me);
            // our other devices are leaving it too, and need not hear of it
            if let Some(member) = next.filter(|_| alone) {
                gr.edit(&me, GroupEdit::Admin { member, on: true });
            }
            let told = runs
                && gr.edit(
                    &me,
                    GroupEdit::Admin {
                        member: me,
                        on: false,
                    },
                );
            let state = gr.state.clone();
            // in a large group, who runs it tells the others
            let large = state.is_large();
            let delta = GroupDelta::between(&before, &state).filter(|_| told);
            if told && (large || delta.is_none()) {
                self.tell_change(&before, &state);
            }
            let told = state.members.iter();
            for m in told.filter(|m| !large || state.rank(m).is_some()).copied() {
                // first, in the same session: they take us off once we no
                // longer run the group
                if let Some(delta) = delta.clone() {
                    self.send_direct(m, DirectContent::GroupChanged(delta), None);
                }
                self.send_direct(m, DirectContent::GroupLeave { group: g }, None);
            }
        }
        self.st.joining.remove(&g);
        self.drop_group(&g);
    }

    /// `from` left. Each administrator gives those who stay a new secret: the
    /// first of them to be online is enough.
    pub(super) fn left_group(&mut self, from: IdentityKey, g: GroupId) {
        self.goes(from, g, GroupEdit::Left(from));
    }

    /// `who` is out, as `edit` says it: administrators note it for all.
    pub(super) fn goes(&mut self, who: IdentityKey, g: GroupId, edit: GroupEdit) {
        let me = self.me();
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return;
        };
        if !gr.state.members.contains(&who) {
            return;
        }
        let before = gr.state.clone();
        let mut after = before.clone();
        after.depart(&who);
        let ours = gr.edit(&me, edit);
        if !ours {
            gr.update(after);
        }
        self.group_changed(&g, &before);
        if ours {
            self.broadcast_group(&g, &before);
        }
    }

    /// The state of a group, as `from` tells it.
    pub(super) fn group_state(&mut self, from: IdentityKey, mut state: GroupState) {
        let me = self.me();
        if !sensible(&mut state) {
            return;
        }
        let g = state.id;
        // only an administrator we asked lets us in a group we asked to join:
        // anyone else who knows its id would make us take theirs for it
        let asked = self.st.asked_to_join(&g, &from);
        let request = self.st.groups.get(&g).is_some_and(|gr| !gr.accepted);
        if asked && request {
            // what someone else sent in its name makes way
            self.st.groups.remove(&g);
        }
        let Some(gr) = self.st.groups.get_mut(&g) else {
            if state.invites(&from, &me) {
                if asked {
                    // the others that the link names may still say that it
                    // was no longer good ([`Engine::join_refused`])
                    let others = self.st.joining.get_mut(&g);
                    if others.is_some_and(|o| o.remove(&from) && o.is_empty()) {
                        self.st.joining.remove(&g);
                    }
                }
                // or made on another of our devices
                let accepted = asked || from == me || self.st.takes_groups_of(&from);
                self.st.groups.insert(g, Group::new(state, from, accepted));
                self.alert_invitation(&from, &g);
                self.dirty = true;
                self.emit_group(&g);
                if from != me {
                    self.introduce(&g);
                }
                self.retry_pending_group();
            }
            return;
        };
        let before = gr.state.clone();
        if !gr.receive(&me, from, state) {
            self.dirty = true; // it may be kept for later
            // made from a change of someone named before them, that they
            // alone tell
            if let Some(earlier) = gr.lacks(&from) {
                self.ask_group(g, earlier);
            }
            return;
        }
        if !gr.state.members.contains(&me) {
            // what we are told then names no channel but one
            for key in before.keys() {
                self.st.forget_keys(&key);
            }
            return self.put_out(&g);
        }
        let theirs = gr.state.clone();
        let again = gr.lost().then(|| gr.redo(&me));
        self.group_changed(&g, &before);
        if let Some(changed) = again {
            if changed {
                self.broadcast_group(&g, &theirs);
            }
            // those we had let in, and who are not there after all
            let now = &self.st.groups[&g].state.members;
            let out = before.members.iter().filter(|m| !now.contains(m));
            for m in out.copied().collect::<Vec<_>>() {
                self.tell_removed(&g, m);
            }
        }
        self.retry_pending_group();
    }

    // ---------------------------------------------------------------- links

    pub(super) fn set_group_link(&mut self, g: GroupId, on: bool) {
        self.edit_group(g, GroupEdit::Link(on.then(random)));
    }

    pub(super) fn join_group(&mut self, invite: GroupInvite) {
        let me = self.me();
        self.use_relay_of(invite.relay, "This group");
        let (group, link) = (invite.group, invite.link);
        if self.st.groups.get(&group).is_some_and(|g| g.accepted) {
            self.emit(Event::Notice(text!("You are in this group already.")));
            return;
        }
        let admins: BTreeSet<_> = invite.admins.into_iter().filter(|a| *a != me).collect();
        for a in &admins {
            self.send_direct(*a, DirectContent::Join { group, link }, None);
        }
        self.st.joining.insert(group, admins);
        self.dirty = true;
        let name = clean(&invite.name, MAX_GROUP_NAME, false);
        self.emit(Event::Notice(match name.is_empty() {
            true => text!(
                "Asked to join the group. It appears here once one of its administrators is online."
            ),
            false => text!(
                "Asked to join %{group}. It appears here once one of its administrators is online.",
                group = name
            ),
        }));
    }

    /// `from` has a link to a group of ours.
    pub(super) fn asked_to_join(&mut self, from: IdentityKey, group: GroupId, link: [u8; 16]) {
        let me = self.me();
        let ours = self.st.groups.get(&group);
        let member = ours.is_some();
        if let Some(gr) = ours.filter(|g| g.state.rank(&me).is_some()) {
            if gr.state.members.contains(&from) {
                // they may have lost it
                let state = gr.state.clone();
                self.send_direct(from, DirectContent::GroupState(state), None);
                return;
            }
            if gr.state.link == Some(link) && !gr.state.banned.contains(&from) {
                if self.let_in_group(group, vec![from]) {
                    return;
                }
                self.no_place_for(&from, &group);
            }
        }
        // an answer tells that this app runs: none to a stranger who names
        // a group that is not ours
        if member || self.welcome(&from) {
            self.send_direct(from, DirectContent::JoinRefused { group }, None);
        }
    }

    /// An administrator will not let us in: the link is no longer good, for
    /// all of those that it names have the same group.
    pub(super) fn join_refused(&mut self, from: IdentityKey, group: GroupId) {
        let Some(asked) = self.st.joining.get_mut(&group) else {
            return;
        };
        if !asked.remove(&from) {
            return;
        }
        self.dirty = true;
        // another one that the link names let us in all the same, who may
        // run the group no more: what they sent is theirs alone
        let joined = self.st.groups.get(&group).filter(|gr| gr.accepted);
        if let Some(name) = joined.map(|gr| gr.state.name.clone()) {
            self.st.joining.remove(&group);
            self.emit(Event::Notice(text!(
                "An administrator named by the link says that it no longer works. “%{group}” may not be the group you meant: ask who gave you the link.",
                group = name
            )));
        } else {
            // nor do we take it from one who answers after this
            self.st.joining.remove(&group);
            self.error(text!(
                "This link to a group no longer works. Ask for a new one."
            ));
        }
    }

    // --------------------------------------------------------------- people

    /// Say who we are to the members of a group we just joined.
    pub(super) fn introduce(&mut self, g: &GroupId) {
        let Some(gr) = self.st.groups.get(g).filter(|g| g.accepted) else {
            return;
        };
        if gr.state.is_large() {
            return self.tell_crowd(g, true);
        }
        for m in gr.state.members.clone() {
            self.tell_member(m, *g, true);
        }
    }

    pub(super) fn tell_member(&mut self, to: IdentityKey, group: GroupId, hello: bool) {
        let (name, picture) = (self.st.display_name.clone(), self.st.picture.clone());
        let me = DirectContent::Member {
            group,
            name,
            picture,
            status: self.st.status.clone(),
            hello,
        };
        // first, for them to tell it with our name in a large group
        self.tell_bot(to);
        self.send_direct(to, me, None);
    }

    /// A member of a group says to us alone who they are.
    pub(super) fn member(&mut self, from: IdentityKey, g: GroupId, person: Person, hello: bool) {
        let Some(changed) = self.is_called(from, g, person) else {
            return;
        };
        let accepted = self.st.groups[&g].accepted;
        if hello && accepted {
            self.tell_member(from, g, false);
            self.tell_if_in_voice(from, g);
        }
        self.pass_card(from, g, hello, changed);
    }

    /// Whether what `from`, a member of the group, says of themselves is new.
    pub(super) fn is_called(
        &mut self,
        from: IdentityKey,
        g: GroupId,
        person: Person,
    ) -> Option<bool> {
        let gr = self.st.groups.get_mut(&g)?;
        if !gr.state.members.contains(&from) {
            return None;
        }
        let person = Person {
            name: clean_name(&person.name),
            picture: person.picture.filter(|p| is_picture(p)),
            status: status::clean_status(person.status, now_millis()),
        };
        let changed = gr.told(from, person);
        if changed {
            self.dirty = true;
            self.emit_group(&g);
        }
        Some(changed)
    }

    /// `member` is out of the group: they are heard and shown no more. If the
    /// group is `rekeyed`, they open nothing that is sealed from now on, even
    /// if they come back ([`GroupState::gone`]), and our keys may stay as long
    /// as every member reads what they seal
    /// ([`Engine::forget_keys_of_gone`]); or else we take new ones if we write
    /// before it is.
    fn member_left(
        &mut self,
        g: &GroupId,
        member: &IdentityKey,
        before: &GroupState,
        rekeyed: bool,
    ) {
        let mut devices = self.devices_of(member).to_vec();
        devices.push(*member);
        for key in before.keys() {
            for d in &devices {
                self.st.group_keys.remove_member(&key, d);
            }
            if let Some(own) = self.st.own_keys.get_mut(&key) {
                let before = own.sent_to.len();
                own.sent_to.retain(|d| !devices.contains(d));
                own.gone |= own.sent_to.len() < before;
            }
        }
        if let Some(gr) = self.st.groups.get_mut(g).filter(|_| !rekeyed) {
            gr.leaked = Some(gr.state.secret);
        }
        if let Some(v) = self.st.in_voice.get_mut(g) {
            v.remove(member);
        }
        self.dirty = true;
    }

    pub(super) fn drop_group(&mut self, g: &GroupId) {
        let keys = match self.st.groups.remove(g) {
            Some(gr) => gr.state.keys(),
            None => [*g].into(),
        };
        for key in &keys {
            self.st.forget_keys(key);
        }
        self.forget(&ConvId::Group(*g));
        self.st
            .pending_group
            .retain(|p| !keys.contains(&p.msg.message.group));
        self.st.in_voice.remove(g);
        self.dirty = true;
        self.emit(Event::GroupRemoved(*g));
    }
}

/// Whether a state that a peer sent can be a group's, once what it shows is
/// cut to size.
fn sensible(s: &mut GroupState) -> bool {
    s.name = clean(&s.name, MAX_GROUP_NAME, false);
    s.lifetime = lifetime::bounded(s.lifetime);
    s.picture = s.picture.take().filter(|p| is_picture(p));
    for c in &mut s.channels {
        c.name = clean(&c.name, MAX_CHANNEL_NAME, false);
    }
    // the first of each name, so that all mean the same by it
    let mut once = HashSet::new();
    s.channels
        .retain(|c| !c.name.is_empty() && once.insert(c.name.clone()));
    s.channels.truncate(MAX_CHANNELS);
    for r in &mut s.rooms {
        r.name = clean(&r.name, MAX_CHANNEL_NAME, false);
    }
    let mut once = HashSet::new();
    s.rooms
        .retain(|r| !r.name.is_empty() && once.insert(r.name.clone()));
    s.rooms.truncate(MAX_ROOMS);
    for r in &mut s.roles {
        r.name = clean(&r.name, MAX_ROLE_NAME, false);
        r.color %= ROLE_COLORS;
        r.by_bots &= !r.moderates;
    }
    let mut once = HashSet::new();
    s.roles.retain(|r| !r.name.is_empty() && once.insert(r.id));
    s.roles.truncate(MAX_ROLES);
    let mut once = HashSet::new();
    s.members.retain(|m| once.insert(*m));
    s.members.truncate(MAX_MEMBERS);
    let members: HashSet<_> = s.members.iter().copied().collect();
    let roles: BTreeSet<_> = s.roles.iter().map(|r| r.id).collect();
    s.holders.retain(|who, held| {
        held.retain(|r| roles.contains(r));
        members.contains(who) && !held.is_empty()
    });
    let mut once = HashSet::new();
    s.banned.retain(|b| !members.contains(b) && once.insert(*b));
    s.banned.truncate(MAX_BANNED);
    s.gone.truncate(MAX_GONE);
    let mut once = HashSet::new();
    // whoever runs the group is no bot
    let admins: Vec<_> = s.active().copied().collect();
    s.bots
        .retain(|b| members.contains(&b.id) && !admins.contains(&b.id) && once.insert(b.id));
    let mut once = HashSet::new();
    let latest = now_millis() + CHANGES_AHEAD;
    s.has_open_channel()
        && !s.rooms.is_empty()
        && s.admins.len() <= MAX_ADMINS
        && s.admins.iter().all(|a| {
            once.insert(a.id) && a.changes <= latest && (!a.active || s.members.contains(&a.id))
        })
        && s.active().next().is_some()
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, PEER};
    use super::*;
    use crate::admins::{self, Admin};
    use crate::picture::tests::picture;
    use std::sync::LazyLock;

    static LINK: LazyLock<[u8; 16]> = LazyLock::new(random);

    fn waiting(b: &mut Bench, peer: IdentityKey) -> Vec<DirectContent> {
        let waiting = b.e.st.pending_plain.remove(&peer);
        waiting.into_iter().flatten().map(|p| p.content).collect()
    }

    /// Whether the user was told of an error since the last call.
    fn failed(b: &Bench) -> bool {
        let told = std::iter::from_fn(|| b.events.try_recv().ok());
        told.filter(|e| matches!(e, Event::Error(_))).count() > 0
    }

    /// A group of `admin` and the others, as we know it.
    fn group(b: &mut Bench, admin: IdentityKey, others: &[IdentityKey]) -> GroupId {
        let state = GroupState::new("team".into(), admin, [&[admin][..], others].concat());
        let g = state.id;
        b.e.st.groups.insert(g, Group::new(state, admin, true));
        g
    }

    fn members(b: &Bench, g: GroupId) -> &[IdentityKey] {
        &b.e.st.groups[&g].state.members
    }

    fn join(group: GroupId, link: [u8; 16]) -> DirectContent {
        DirectContent::Join { group, link }
    }

    #[tokio::test]
    async fn whoever_has_the_link_of_a_group_joins_it() {
        let mut b = Bench::new("link");
        let me = b.e.me();
        let g = group(&mut b, me, &[]);
        let refused = |b: &mut Bench, link| {
            b.e.direct(*PEER, 0, join(g, link));
            match &waiting(b, *PEER)[..] {
                [DirectContent::JoinRefused { group }] => *group == g,
                [DirectContent::GroupState(s)] => !s.members.contains(&PEER),
                other => panic!("{other:?}"),
            }
        };
        assert!(refused(&mut b, *LINK), "there is no link");
        b.e.command(Command::SetGroupLink { group: g, on: true });
        let link = b.e.group_view(&g).unwrap().link.unwrap();
        assert!(refused(&mut b, *LINK), "another");
        assert!(!refused(&mut b, link));
        assert_eq!(members(&b, g), [me, *PEER]);
        assert!(!b.e.st.contacts.contains_key(&*PEER), "still a stranger");
        assert!(!refused(&mut b, *LINK), "a member is told again");
        // removed, they need a new link
        b.e.command(Command::RemoveGroupMember {
            group: g,
            member: *PEER,
        });
        waiting(&mut b, *PEER);
        assert!(refused(&mut b, link));
        b.e.command(Command::SetGroupLink {
            group: g,
            on: false,
        });
        assert_eq!(b.e.group_view(&g).unwrap().link, None);
        // naming a group that is not ours does not tell a stranger that this
        // app runs, but a contact reads that the link is of no use
        b.e.direct(*PEER, 0, join([9; 16], link));
        assert!(waiting(&mut b, *PEER).is_empty());
        let friend = random();
        b.e.command(Command::AddContact {
            id: friend,
            name: "Friend".into(),
        });
        waiting(&mut b, friend);
        b.e.direct(friend, 0, join([9; 16], link));
        assert!(matches!(
            waiting(&mut b, friend)[..],
            [DirectContent::JoinRefused { .. }]
        ));
        // a member who is no administrator lets nobody in
        let theirs = group(&mut b, random(), &[me]);
        b.e.st.groups.get_mut(&theirs).unwrap().state.link = Some(*LINK);
        b.e.direct(*PEER, 0, join(theirs, *LINK));
        assert_eq!(members(&b, theirs).len(), 2);
    }

    #[tokio::test]
    async fn only_who_was_asked_lets_us_in_a_group() {
        let mut b = Bench::new("asked-only");
        let (me, other) = (b.e.me(), random());
        let real = GroupState::new("team".into(), *PEER, vec![*PEER, me]);
        let mut theirs = GroupState::new("team".into(), other, vec![other, me]);
        theirs.id = real.id;
        let g = real.id;
        b.e.command(Command::JoinGroup(GroupInvite {
            group: g,
            link: *LINK,
            name: "team".into(),
            admins: vec![*PEER],
            relay: None,
        }));
        b.e.direct(other, 0, DirectContent::GroupState(theirs));
        assert!(b.e.st.joining.contains_key(&g), "still waiting");
        assert!(b.e.st.groups.get(&g).is_none_or(|gr| !gr.accepted));
        b.e.direct(*PEER, 0, DirectContent::GroupState(real));
        let gr = &b.e.st.groups[&g];
        assert!(gr.accepted && b.e.st.joining.is_empty());
        assert!(gr.state.rank(&PEER).is_some() && !gr.state.members.contains(&other));
    }

    #[tokio::test]
    async fn a_group_we_asked_to_join_needs_no_answer() {
        let mut b = Bench::new("join");
        let (me, other) = (b.e.me(), random());
        let state = GroupState::new("team".into(), *PEER, vec![*PEER, me]);
        let relay = Relay {
            addr: "one:1".into(),
            pins: vec![],
        };
        let invite = GroupInvite {
            group: state.id,
            link: *LINK,
            name: "team".into(),
            admins: vec![*PEER, other, me],
            relay: Some(relay.clone()),
        };
        b.e.command(Command::JoinGroup(invite.clone()));
        assert_eq!(b.e.st.relay, Some(relay));
        for p in [*PEER, other] {
            let asked = waiting(&mut b, p);
            assert!(
                matches!(asked[..], [DirectContent::Join { group, link }] if group == state.id && link == *LINK)
            );
        }
        // one lets us in
        let group = state.id;
        b.e.st.display_name = "Zoe".into();
        b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
        assert!(b.e.st.groups[&group].accepted);
        assert_eq!(b.e.st.joining[&group], [other].into(), "still to answer");
        assert!(matches!(
            &waiting(&mut b, *PEER)[..],
            [DirectContent::Member { name, hello: true, .. }] if name == "Zoe"
        ));
        b.e.command(Command::JoinGroup(invite.clone()));
        assert!(waiting(&mut b, *PEER).is_empty(), "already there");
        // and the other says that the link is no longer good: we are told
        let warned = |b: &Bench| {
            let told = std::iter::from_fn(|| b.events.try_recv().ok());
            told.filter(|e| matches!(e, Event::Notice(t) if t.key.contains("may not be the group")))
                .count()
        };
        assert_eq!(warned(&b), 0);
        b.e.direct(random(), 0, DirectContent::JoinRefused { group });
        assert_eq!(warned(&b), 0, "not one we asked");
        b.e.direct(other, 0, DirectContent::JoinRefused { group });
        assert_eq!(warned(&b), 1);
        assert!(b.e.st.joining.is_empty() && b.e.st.groups[&group].accepted);
        b.e.direct(other, 0, DirectContent::JoinRefused { group });
        assert_eq!(warned(&b), 0, "once");

        // whoever leaves waits for nobody's answer
        b.e.command(Command::JoinGroup(invite.clone()));
        b.e.st.groups.remove(&group);
        b.e.command(Command::JoinGroup(invite.clone()));
        b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
        assert!(b.e.st.joining.contains_key(&group));
        b.e.command(Command::LeaveGroup(group));
        assert!(b.e.st.joining.is_empty());

        // one refuses first: the link is no longer good, and what another
        // sends then is not the group we asked for
        b.e.command(Command::JoinGroup(invite));
        failed(&b);
        b.e.direct(random(), 0, DirectContent::JoinRefused { group });
        assert!(!failed(&b) && b.e.st.joining.contains_key(&group));
        b.e.direct(other, 0, DirectContent::JoinRefused { group });
        assert!(failed(&b) && b.e.st.joining.is_empty());
        b.e.direct(*PEER, 0, DirectContent::JoinRefused { group });
        assert!(!failed(&b));
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert!(b.e.st.groups.get(&group).is_none_or(|gr| !gr.accepted));
    }

    #[tokio::test]
    async fn the_members_of_a_group_say_who_they_are() {
        let mut b = Bench::new("people");
        let me = b.e.me();
        let g = group(&mut b, random(), &[*PEER, me]);
        b.e.st.display_name = "Zoe".into();
        let shown = Arc::new(picture(9));
        let says = |name: &str, picture: &Arc<Vec<u8>>, hello| DirectContent::Member {
            group: g,
            name: name.into(),
            picture: Some(picture.clone()),
            status: None,
            hello,
        };
        b.e.direct(random(), 0, says("Eve", &shown, true));
        b.e.direct(*PEER, 0, says("Ann", &Arc::new(vec![1]), false));
        assert!(waiting(&mut b, *PEER).is_empty());
        let person = |picture| Person {
            name: "Ann".into(),
            picture,
            status: None,
        };
        let people = |b: &Bench| b.e.group_view(&g).unwrap().people;
        assert_eq!(people(&b), [(*PEER, person(None))], "not a picture");
        b.e.direct(*PEER, 0, says("Ann", &shown, true));
        assert_eq!(people(&b), [(*PEER, person(Some(shown.clone())))]);
        assert!(matches!(
            &waiting(&mut b, *PEER)[..],
            [DirectContent::Member { name, hello: false, .. }] if name == "Zoe"
        ));
        assert!(b.e.st.contacts.is_empty(), "no request");

        // nobody learns who we are from a group we have not accepted
        b.e.st.groups.get_mut(&g).unwrap().accepted = false;
        b.e.direct(*PEER, 0, says("Ann", &shown, true));
        b.e.command(Command::SetDisplayName("Zoé".into()));
        assert!(waiting(&mut b, *PEER).is_empty());
        b.e.command(Command::Accept(ConvId::Group(g)));
        assert!(matches!(
            &waiting(&mut b, *PEER)[..],
            [DirectContent::Member { name, hello: true, .. }] if name == "Zoé"
        ));
        b.e.direct(*PEER, 0, DirectContent::GroupLeave { group: g });
        assert!(people(&b).is_empty(), "gone with them");

        let other = random();
        // also when it is up to another to change the group
        let g = group(&mut b, *PEER, &[me, other]);
        let member = DirectContent::Member {
            group: g,
            name: "Eve".into(),
            picture: None,
            status: None,
            hello: false,
        };
        b.e.direct(other, 0, member);
        assert_eq!(b.e.group_view(&g).unwrap().people.len(), 1);
        b.e.direct(other, 0, DirectContent::GroupLeave { group: g });
        assert!(b.e.group_view(&g).unwrap().people.is_empty());
    }

    #[tokio::test]
    async fn a_picture_goes_to_contacts_and_groups() {
        let mut b = Bench::new("picture");
        let (me, friend) = (b.e.me(), random());
        b.e.command(Command::SetDisplayName("Zoe".into()));
        b.e.ensure_contact(friend, true);
        let g = group(&mut b, me, &[*PEER]);
        b.e.command(Command::SetPicture(Some(vec![1])));
        assert!(failed(&b) && b.e.st.picture.is_none());
        let mine = Arc::new(picture(1));
        b.e.command(Command::SetPicture(Some(mine.to_vec())));
        assert_eq!(b.e.snapshot().picture, Some(mine.clone()));
        assert!(matches!(
            &waiting(&mut b, friend)[..],
            [DirectContent::Profile { picture: Some(p), .. }] if *p == mine
        ));
        assert!(matches!(
            &waiting(&mut b, *PEER)[..],
            [DirectContent::Member { picture: Some(p), hello: false, .. }] if *p == mine
        ));

        // theirs is shown once we know them
        for (peer, known) in [(friend, true), (*PEER, false)] {
            for (p, kept) in [(vec![1], None), (mine.to_vec(), Some(mine.clone()))] {
                let (name, picture) = ("Ann".into(), Some(Arc::new(p)));
                let status = None;
                let profile = DirectContent::Profile {
                    name,
                    picture,
                    status,
                };
                b.e.direct(peer, 0, profile);
                let view = b.e.contact_view(&peer).unwrap();
                assert_eq!(view.picture, kept.filter(|_| known));
            }
        }

        for (p, kept) in [(vec![1], false), (mine.to_vec(), true)] {
            let picture = Some(p);
            b.e.command(Command::SetGroupPicture { group: g, picture });
            assert_eq!(b.e.group_view(&g).unwrap().picture.is_some(), kept);
        }
    }

    #[tokio::test]
    async fn two_administrators_who_change_a_group_at_once_agree() {
        let mut b = Bench::new("at-once");
        let (me, new) = (b.e.me(), random());
        let other = random();
        let g = group(&mut b, *PEER, &[me, other]);
        let mut theirs = b.e.st.groups[&g].clone();
        let on = true;
        theirs.edit(&PEER, GroupEdit::Admin { member: me, on });
        let state = theirs.state.clone();
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(b.e.group_view(&g).unwrap().admins, [*PEER, me]);
        // we let someone in while they remove someone
        b.e.command(Command::AddGroupMembers {
            group: g,
            members: vec![new],
        });
        theirs.edit(&PEER, GroupEdit::Remove(other));
        let old = b.e.st.groups[&g].state.secret;
        let told = waiting(&mut b, *PEER);
        b.told_in_group(*PEER, &old, &told);
        waiting(&mut b, new);
        let state = theirs.state.clone();
        let secret = state.secret;
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(members(&b, g), [*PEER, me, new]);
        assert_eq!(b.e.st.groups[&g].state.secret, secret);
        let now = b.e.st.groups[&g].state.clone();
        let [DirectContent::GroupState(s)] = &waiting(&mut b, new)[..] else {
            panic!("not told");
        };
        assert_eq!(*s, now);
        assert!(waiting(&mut b, *PEER).is_empty(), "they have our key");
        let [GroupContent::Changed(delta)] = &b.told_in_group(*PEER, &secret, &told)[..] else {
            panic!("not told");
        };
        assert_eq!(delta.clone().apply(&theirs.state), Some(now));
        // we are not to remove who made us one
        failed(&b);
        let member = *PEER;
        b.e.command(Command::RemoveGroupMember { group: g, member });
        assert!(failed(&b));

        // now they take the role back while we let someone else in: that one
        // was told of a group they are not in
        b.e.command(Command::AddGroupMembers {
            group: g,
            members: vec![other],
        });
        waiting(&mut b, other);
        theirs.edit(
            &PEER,
            GroupEdit::Admin {
                member: me,
                on: false,
            },
        );
        let state = theirs.state.clone();
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(members(&b, g), [*PEER, me]);
        assert!(matches!(
            &waiting(&mut b, other)[..],
            [.., DirectContent::GroupState(s)]
                if s.secret == [0; 32] && !s.members.contains(&other)
        ));
    }

    #[tokio::test]
    async fn who_joins_a_group_may_join_its_call() {
        let mut b = Bench::new("late-caller");
        let me = b.e.me();
        let g = group(&mut b, me, &[]);
        b.e.command(Command::JoinVoice(g));
        let call = b.e.call.as_ref().unwrap().id;
        let members = vec![*PEER];
        b.e.command(Command::AddGroupMembers { group: g, members });
        let now = b.e.call.as_ref().unwrap();
        assert_eq!((now.id, &now.allowed), (call, &[*PEER].into()));
        // who goes does not know where it goes on
        let member = *PEER;
        b.e.command(Command::RemoveGroupMember { group: g, member });
        assert_ne!(b.e.call.as_ref().unwrap().id, call);
    }

    #[tokio::test]
    async fn only_the_last_administrator_names_another_on_leaving() {
        let mut b = Bench::new("leave");
        let (me, other) = (b.e.me(), random());
        let on = true;
        for (admin, two) in [(*PEER, false), (me, true)] {
            let g = group(
                &mut b,
                admin,
                &[if admin == me { *PEER } else { me }, other],
            );
            let gr = b.e.st.groups.get_mut(&g).unwrap();
            if two {
                assert!(gr.edit(&me, GroupEdit::Admin { member: *PEER, on }));
            }
            failed(&b);
            b.e.command(Command::LeaveGroup(g));
            assert!(!failed(&b));
            // one who runs the group gives that up first
            let told = waiting(&mut b, other);
            assert_eq!(told.len(), 1 + usize::from(two));
            assert!(matches!(
                told[..],
                [.., DirectContent::GroupLeave { group }] if group == g
            ));
            if let [DirectContent::GroupChanged(delta), _] = &told[..] {
                assert_eq!(delta.admins.iter().filter(|a| a.active).count(), 1);
                assert_eq!(admins::rank(&delta.admins, &me), None);
            }
        }
    }

    #[tokio::test]
    async fn a_state_out_of_bounds_is_refused() {
        let mut b = Bench::new("bounds");
        let me = b.e.me();
        let g = group(&mut b, *PEER, &[me]);
        let hour = 3600 * 1000;
        let mut takes = |change: &dyn Fn(&mut GroupState)| {
            let mut state = b.e.st.groups[&g].state.clone();
            change(&mut state);
            b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
            b.e.st.groups[&g].state == state
        };
        let administrators = |n: usize| {
            move |s: &mut GroupState| {
                s.admins[0].changes += 1;
                s.admins.truncate(1);
                while s.admins.len() < n {
                    s.admins.push(Admin {
                        id: random(),
                        changes: 0,
                        active: false,
                    });
                }
            }
        };
        assert!(!takes(&administrators(4 * MAX_RECIPIENTS + 1)));
        assert!(takes(&administrators(4 * MAX_RECIPIENTS)));
        let now = now_millis();
        assert!(!takes(&|s| s.admins[0].changes = now + 25 * hour));
        assert!(takes(&|s| s.admins[0].changes = now + 23 * hour));
    }

    #[test]
    fn rooms_roles_and_bans_of_a_peer_are_put_in_order() {
        let role = |id, name: &str| Role {
            id,
            name: name.into(),
            color: ROLE_COLORS + 1,
            moderates: false,
            by_bots: false,
        };
        let (gone, held) = ([8; 32], |roles: &[RoleId]| roles.iter().copied().collect());
        let mut s = GroupState::new("team".into(), [1; 32], vec![[1; 32], [2; 32], [3; 32]]);
        s.rooms = ["general", " ", "Games", "Games"].map(Room::from).into();
        s.roles = vec![
            role(1, "one"),
            role(1, "again"),
            role(2, " "),
            role(3, "one"),
        ];
        s.holders = [
            ([2; 32], held(&[1, 2])),
            ([3; 32], held(&[2])),
            (gone, held(&[1])),
        ]
        .into();
        s.banned = vec![gone, [2; 32], gone, [9; 32]];
        assert!(sensible(&mut s));
        let rooms: Vec<_> = s.rooms.iter().map(|r| &r.name[..]).collect();
        assert_eq!(rooms, ["general", "Games"]);
        let roles: Vec<_> = s
            .roles
            .iter()
            .map(|r| (r.id, &r.name[..], r.color))
            .collect();
        assert_eq!(roles, [(1, "one", 1), (3, "one", 1)]);
        assert_eq!(s.holders, [([2; 32], held(&[1]))].into());
        assert_eq!(s.banned, [gone, [9; 32]]);
    }

    #[test]
    fn a_peer_marks_as_bots_only_members_that_run_nothing_and_once() {
        let mut s = GroupState::new("team".into(), [1; 32], vec![[1; 32], [2; 32], [3; 32]]);
        let marked = [[1; 32], [2; 32], [2; 32], [8; 32], [3; 32]];
        s.bots = marked.map(BotAccess::limited).to_vec();
        assert!(sensible(&mut s));
        assert_eq!(s.bots, [[2; 32], [3; 32]].map(BotAccess::limited));
    }

    #[tokio::test]
    async fn a_new_role_is_cut_to_size_and_they_are_so_many() {
        let mut b = Bench::new("roles");
        let me = b.e.me();
        let g = group(&mut b, me, &[]);
        let set = |id, name: String| Command::SetRole {
            group: g,
            id,
            name,
            color: ROLE_COLORS + 2,
            moderates: false,
            by_bots: false,
        };
        for n in 0..MAX_ROLES {
            b.e.command(set(None, format!(" {n}{}", "x".repeat(MAX_ROLE_NAME))));
        }
        assert!(!failed(&b));
        let roles = b.e.st.groups[&g].state.roles.clone();
        assert_eq!((roles.len(), roles[0].color), (MAX_ROLES, 2));
        assert_eq!(roles[0].name, format!("0{}", "x".repeat(MAX_ROLE_NAME - 1)));
        b.e.command(set(None, "one more".into()));
        assert!(failed(&b));
        b.e.command(set(Some(roles[0].id), "renamed".into()));
        assert!(!failed(&b));
        let now = &b.e.st.groups[&g].state.roles;
        assert_eq!((now.len(), &now[0].name[..]), (MAX_ROLES, "renamed"));
    }

    #[tokio::test]
    async fn a_group_we_asked_to_join_comes_past_other_requests() {
        let mut b = Bench::new("asked");
        let state = GroupState::new("team".into(), *PEER, vec![*PEER, b.e.me()]);
        let state = DirectContent::GroupState(state);
        let DirectContent::GroupState(GroupState { id, .. }) = state else {
            unreachable!()
        };
        b.e.st.blocked.insert(*PEER, String::new());
        assert!(b.e.st.ignores(&PEER, &state));
        b.e.st.joining.insert(id, [*PEER].into());
        assert!(!b.e.st.ignores(&PEER, &state));
    }
}
