//! Groups: what their administrators change, who joins and who leaves.

use super::*;
use crate::group::{GroupEdit, Person};
use crate::picture::is_picture;

/// How far ahead of our clock the number of a change may be. The numbers are
/// small, but for a profile back from a backup, which counts from the time it
/// is ([`Engine::tell_restored`]).
const CHANGES_AHEAD: u64 = 24 * 3600 * 1000;
/// People a group ever had for administrators, at most.
const MAX_ADMINS: usize = 4 * MAX_RECIPIENTS;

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
        let state = GroupState::new(name, me, all);
        let g = state.id;
        self.st.groups.insert(g, Group::new(state, me, true));
        self.dirty = true;
        self.broadcast_group(&g);
        self.emit_group(&g);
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
        if !gr.edit(&me, edit) {
            return false;
        }
        self.broadcast_group(&g);
        self.group_changed(&g, &before);
        true
    }

    pub(super) fn broadcast_group(&mut self, g: &GroupId) {
        let Some(state) = self.st.groups.get(g).map(|gr| gr.state.clone()) else {
            return;
        };
        self.tell_own(&Own::Group(state.clone()));
        self.tell_members(&state);
    }

    fn tell_members(&mut self, state: &GroupState) {
        for m in &state.members {
            self.send_direct(*m, DirectContent::GroupState(state.clone()), None);
        }
    }

    /// See to what follows from a change of a group that was `before`.
    fn group_changed(&mut self, g: &GroupId, before: &GroupState) {
        let Some(gr) = self.st.groups.get(g) else {
            return;
        };
        let rekeyed = gr.state.secret != before.secret;
        let there = |m: &&IdentityKey| !gr.state.members.contains(m);
        let gone: Vec<_> = before.members.iter().filter(there).copied().collect();
        for m in &gone {
            self.member_left(g, m);
        }
        let me = self.me();
        if let Some(c) = self.call.as_mut().filter(|c| c.conv == ConvId::Group(*g)) {
            // who joins the group may join its call
            let members = self.st.groups[g].state.members.iter();
            c.allowed = members.filter(|m| **m != me).copied().collect();
        }
        if rekeyed {
            self.follow_group_call(*g);
        }
        self.forget_channels(g);
        self.dirty = true;
        self.emit_group(g);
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

    pub(super) fn add_channel(&mut self, g: GroupId, name: &str) {
        let name = clean(name, MAX_CHANNEL_NAME, false);
        let name = name.to_lowercase().replace(' ', "-");
        let me = self.me();
        let full = |s: &GroupState| s.rank(&me).is_some() && s.channels.len() >= MAX_CHANNELS;
        if self.st.groups.get(&g).is_some_and(|gr| full(&gr.state)) {
            self.error(text!(
                "A group has at most %{max} channels.",
                max = MAX_CHANNELS
            ));
            return;
        }
        self.edit_group(g, GroupEdit::AddChannel(name));
    }

    pub(super) fn add_members(&mut self, g: GroupId, new: Vec<IdentityKey>) {
        let me = self.me();
        let gr = self.st.groups.get(&g);
        if let Some(gr) = gr.filter(|gr| gr.state.rank(&me).is_some()) {
            let there: HashSet<_> = gr.state.members.iter().chain(&new).collect();
            self.members_left_out(there.len());
        }
        self.edit_group(g, GroupEdit::Add(new));
    }

    pub(super) fn set_group_admin(&mut self, g: GroupId, member: IdentityKey, on: bool) {
        self.edit_group(g, GroupEdit::Admin { member, on });
    }

    pub(super) fn remove_member(&mut self, g: GroupId, member: IdentityKey) {
        let me = self.me();
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        if !gr.state.overrules(&me, &member) {
            self.error(text!(
                "Only an administrator named before them can remove them."
            ));
            return;
        }
        if self.edit_group(g, GroupEdit::Remove(member)) {
            self.tell_removed(&g, member);
        }
    }

    fn tell_removed(&mut self, g: &GroupId, member: IdentityKey) {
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
        let there = |c: &String| gr.state.channels.contains(c);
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
            let s = &gr.state;
            // the last administrator names another first
            let alone = s.rank(&me).is_some() && s.active().count() == 1;
            let next = s.members.iter().find(|m| **m != me).copied();
            // our other devices are leaving it too, and need not hear of it
            let named = next.filter(|_| alone);
            let named = named.is_some_and(|member| {
                let edit = GroupEdit::Admin { member, on: true };
                gr.edit(&me, edit)
            });
            let state = gr.state.clone();
            if named {
                self.tell_members(&state);
            }
            for m in state.members {
                self.send_direct(m, DirectContent::GroupLeave { group: g }, None);
            }
        }
        self.drop_group(&g);
    }

    /// `from` left. Each administrator gives those who stay a new secret: the
    /// first of them to be online is enough.
    pub(super) fn left_group(&mut self, from: IdentityKey, g: GroupId) {
        let me = self.me();
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return;
        };
        if !gr.state.members.contains(&from) {
            return;
        }
        let before = gr.state.clone();
        let mut after = before.clone();
        after.depart(&from);
        if after.rank(&me).is_some() {
            // they may have been the last one, and we the next
            gr.state.set_admin(me, true);
        }
        if gr.edit(&me, GroupEdit::Left(from)) {
            self.broadcast_group(&g);
        } else {
            gr.update(after);
        }
        self.group_changed(&g, &before);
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
                    self.st.joining.remove(&g);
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
            return;
        }
        if !gr.state.members.contains(&me) {
            let name = before.name;
            self.emit(Event::Notice(text!(
                "You were removed from “%{group}”.",
                group = name
            )));
            self.drop_group(&g);
            return;
        }
        if gr.lost() {
            if gr.redo(&me) {
                self.broadcast_group(&g);
            }
            // those we had let in, and who are not there after all
            let now = &self.st.groups[&g].state.members;
            let out = before.members.iter().filter(|m| !now.contains(m));
            for m in out.copied().collect::<Vec<_>>() {
                self.tell_removed(&g, m);
            }
        }
        self.group_changed(&g, &before);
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
            if gr.state.link == Some(link) {
                if self.edit_group(group, GroupEdit::Add(vec![from])) {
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

    /// An administrator will not let us in: give up once none is left to.
    pub(super) fn join_refused(&mut self, from: IdentityKey, group: GroupId) {
        let Some(asked) = self.st.joining.get_mut(&group) else {
            return;
        };
        if asked.remove(&from) {
            self.dirty = true;
            if asked.is_empty() {
                self.st.joining.remove(&group);
                self.error(text!(
                    "This link to a group no longer works. Ask for a new one."
                ));
            }
        }
    }

    // --------------------------------------------------------------- people

    /// Say who we are to the members of a group we just joined.
    pub(super) fn introduce(&mut self, g: &GroupId) {
        let Some(gr) = self.st.groups.get(g).filter(|g| g.accepted) else {
            return;
        };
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
        self.send_direct(to, me, None);
    }

    /// A member of a group says who they are.
    pub(super) fn member(&mut self, from: IdentityKey, g: GroupId, person: Person, hello: bool) {
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return;
        };
        if !gr.state.members.contains(&from) {
            return;
        }
        let person = Person {
            name: clean_name(&person.name),
            picture: person.picture.filter(|p| is_picture(p)),
            status: status::clean_status(person.status, now_millis()),
        };
        let accepted = gr.accepted;
        if gr.people.get(&from) != Some(&person) {
            gr.people.insert(from, person);
            self.dirty = true;
            self.emit_group(&g);
        }
        if hello && accepted {
            self.tell_member(from, g, false);
            self.tell_if_in_voice(from, g);
        }
    }

    /// `member` is out of the group: they are heard and shown no more, and
    /// our next message there takes a new key, which they do not get.
    pub(super) fn member_left(&mut self, g: &GroupId, member: &IdentityKey) {
        for d in self.devices_of(member).to_vec() {
            self.st.group_keys.remove_member(g, &d);
        }
        self.st.own_keys.remove(g);
        if let Some(v) = self.st.in_voice.get_mut(g) {
            v.remove(member);
        }
        self.dirty = true;
    }

    pub(super) fn drop_group(&mut self, g: &GroupId) {
        self.st.groups.remove(g);
        self.st.own_keys.remove(g);
        self.st.group_keys.remove_group(g);
        self.forget(&ConvId::Group(*g));
        self.st.pending_group.retain(|p| &p.msg.group != g);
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
    let channels = s.channels.iter().map(|c| clean(c, MAX_CHANNEL_NAME, false));
    s.channels = channels
        .filter(|c| !c.is_empty())
        .take(MAX_CHANNELS)
        .collect();
    let mut once = HashSet::new();
    s.members.retain(|m| once.insert(*m));
    s.members.truncate(MAX_MEMBERS);
    let mut once = HashSet::new();
    let latest = now_millis() + CHANGES_AHEAD;
    !s.channels.is_empty()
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
    use crate::admins::Admin;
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
        // one refuses, not the other
        let group = state.id;
        b.e.direct(other, 0, DirectContent::JoinRefused { group });
        assert!(!failed(&b) && b.e.st.joining.contains_key(&group));
        b.e.st.display_name = "Zoe".into();
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert!(b.e.st.groups[&group].accepted && b.e.st.joining.is_empty());
        assert!(matches!(
            &waiting(&mut b, *PEER)[..],
            [DirectContent::Member { name, hello: true, .. }] if name == "Zoe"
        ));
        b.e.command(Command::JoinGroup(invite.clone()));
        assert!(waiting(&mut b, *PEER).is_empty(), "already there");

        b.e.command(Command::LeaveGroup(group));
        b.e.command(Command::JoinGroup(invite));
        failed(&b);
        for (from, over) in [
            (random(), false),
            (*PEER, false),
            (other, true),
            (*PEER, false),
        ] {
            b.e.direct(from, 0, DirectContent::JoinRefused { group });
            assert_eq!(failed(&b), over);
        }
        assert!(b.e.st.joining.is_empty());
    }

    #[tokio::test]
    async fn the_members_of_a_group_say_who_they_are() {
        let mut b = Bench::new("people");
        let me = b.e.me();
        let g = group(&mut b, *PEER, &[me]);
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
        waiting(&mut b, *PEER);
        waiting(&mut b, new);
        let state = theirs.state.clone();
        let secret = state.secret;
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(members(&b, g), [*PEER, me, new]);
        assert_eq!(b.e.st.groups[&g].state.secret, secret);
        for p in [*PEER, new] {
            let [DirectContent::GroupState(s)] = &waiting(&mut b, p)[..] else {
                panic!("not told");
            };
            assert_eq!(*s, b.e.st.groups[&g].state);
        }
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
            assert!(matches!(
                waiting(&mut b, other)[..],
                [DirectContent::GroupLeave { group }] if group == g
            ));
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
