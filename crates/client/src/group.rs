//! A group as this device knows it, and how its administrators change it.
//!
//! Each change makes a whole new state, sent to every member. Which of two
//! states replaces the other is [`GroupState::follows`]'s to say.

use crate::admins;
use crate::api::{ConvAlerts, MAX_BANNED, MAX_CHANNELS, MAX_MEMBERS, MAX_ROLES, MAX_ROOMS, Status};
use crate::content::GroupState;
use crate::delta::GroupDelta;
use crate::rights::{Access, BotAccess, Channel, Role, RoleId, Room};
use clos_crypto::prims::random;
use clos_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

/// Secrets of a group kept after it changes ([`Group::old_secrets`]).
pub const OLD_SECRETS: usize = 2;
/// Our last changes, kept to make them again ([`Group::redo`]).
const OURS_MAX: usize = 64;
/// States kept until the one they were made from ([`Group::early`]).
const EARLY_MAX: usize = 16;
/// States kept to apply to them what changed since ([`Group::changed_by`]).
const BEFORE_MAX: usize = 3;
/// Bytes of a group at most, for who joins gets all of it in one message
/// ([`clos_proto::MAX_PAYLOAD`]), beside the keys that may come with it.
/// 1,000 members with three roles each, 100 channels and 500 bans fit.
pub const STATE_MAX: usize = 118 << 10;

/// What a member says of themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub picture: Option<Arc<Vec<u8>>>,
    pub status: Option<Status>,
}

/// That someone has a role, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wish {
    pub role: RoleId,
    pub member: IdentityKey,
    pub on: bool,
}

/// What an administrator does to a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupEdit {
    Rename(String),
    Picture(Option<Arc<Vec<u8>>>),
    Lifetime(Option<u32>),
    Add(Vec<IdentityKey>),
    Remove(IdentityKey),
    /// Someone left on their own: the others get a new secret.
    Left(IdentityKey),
    /// A member took one of their devices off, which knows this secret.
    Rekey([u8; 32]),
    Admin {
        member: IdentityKey,
        on: bool,
    },
    AddChannel(String),
    RemoveChannel(String),
    Link(Option<[u8; 16]>),
    /// Remove someone for good.
    Ban(IdentityKey),
    Unban(IdentityKey),
    /// Whom the channel of this name is for.
    SetChannel(Channel),
    AddRoom(String),
    RemoveRoom(String),
    SetRoom(Room),
    /// Make a role, or change the one with its id.
    SetRole(Role),
    RemoveRole(RoleId),
    GiveRole {
        role: RoleId,
        member: IdentityKey,
        on: bool,
    },
    /// Whether who joins is given the last messages.
    Past(bool),
    /// Members that are bots, which read what is addressed to them.
    AddBots(Vec<IdentityKey>),
    /// What a bot reads.
    Bot {
        bot: IdentityKey,
        reads_all: bool,
    },
    /// What a bot asked for, as far as it may.
    Grant {
        bot: IdentityKey,
        wishes: Vec<Wish>,
    },
}

impl GroupEdit {
    /// Do it as `by`, an administrator. Whether that changed anything.
    fn apply(&self, by: &IdentityKey, s: &mut GroupState) -> bool {
        fn set<T: PartialEq>(old: &mut T, new: T) -> bool {
            let changed = *old != new;
            *old = new;
            changed
        }
        match self {
            Self::Rename(name) => !name.is_empty() && set(&mut s.name, name.clone()),
            Self::Picture(p) => set(&mut s.picture, p.clone()),
            Self::Lifetime(secs) => set(&mut s.lifetime, *secs),
            Self::Link(link) => set(&mut s.link, *link),
            Self::Add(members) => {
                let before = s.members.len();
                for m in members {
                    let may = !s.members.contains(m) && !s.banned.contains(m);
                    if may && s.members.len() < MAX_MEMBERS {
                        s.let_back_in(m);
                        s.members.push(*m);
                    }
                }
                s.members.len() > before
            }
            Self::Remove(m) => remove(by, m, s),
            Self::Ban(m) => {
                // who is gone may be banned all the same
                if by == m || s.banned.contains(m) || !s.overrules(by, m) {
                    return false;
                }
                remove(by, m, s);
                s.banned.push(*m);
                if s.banned.len() > MAX_BANNED {
                    s.banned.remove(0);
                }
                true
            }
            Self::Unban(m) => {
                let before = s.banned.len();
                s.banned.retain(|b| b != m);
                s.banned.len() < before
            }
            Self::Left(m) => {
                let left = s.depart(m);
                if left {
                    s.part_from(m);
                }
                left
            }
            Self::Rekey(old) => {
                // unless another administrator did
                let known = s.secret == *old;
                if known {
                    s.secret = random();
                    s.link = s.link.map(|_| random());
                }
                known
            }
            Self::Admin { member, on } => {
                // a bot runs a group only if nobody else is left to
                if *on && s.bot(member).is_some() && s.heir(by) != Some(*member) {
                    return false;
                }
                // an administrator may step down, not the last one
                let may = match member == by {
                    true => !on && s.active().count() > 1,
                    false => s.overrules(by, member) && s.members.contains(member),
                };
                let changed = may && s.set_admin(*member, *on);
                if changed && !on {
                    // a link may name them: whoever joins by it asks them
                    s.link = s.link.map(|_| random());
                }
                changed
            }
            Self::AddChannel(name) => {
                let new = !name.is_empty()
                    && s.channel(name).is_none()
                    && s.channels.len() < MAX_CHANNELS;
                if new {
                    s.channels.push(name.as_str().into());
                }
                new
            }
            Self::RemoveChannel(name) => channels(s, |all| all.retain(|c| c.name != *name)),
            Self::SetChannel(new) => channels(s, |all| {
                let old = all.iter_mut().find(|c| c.name == new.name);
                old.into_iter().for_each(|c| *c = new.clone());
            }),
            Self::AddRoom(name) => {
                let new = !name.is_empty() && s.room(name).is_none() && s.rooms.len() < MAX_ROOMS;
                if new {
                    s.rooms.push(name.as_str().into());
                }
                new
            }
            Self::RemoveRoom(name) => {
                let before = s.rooms.len();
                if before > 1 {
                    s.rooms.retain(|r| r.name != *name);
                }
                s.rooms.len() < before
            }
            Self::SetRoom(new) => {
                let old = s.rooms.iter_mut().find(|r| r.name == new.name);
                old.is_some_and(|r| set(r, new.clone()))
            }
            Self::SetRole(new) => {
                if new.name.is_empty() {
                    return false;
                }
                let full = s.roles.len() >= MAX_ROLES;
                match s.roles.iter_mut().find(|r| r.id == new.id) {
                    Some(r) => return set(r, new.clone()),
                    None if full => return false,
                    None => {}
                }
                s.roles.push(new.clone());
                true
            }
            Self::RemoveRole(id) => {
                let before = s.roles.len();
                s.roles.retain(|r| r.id != *id);
                s.holders.retain(|_, held| {
                    held.remove(id);
                    !held.is_empty()
                });
                let channels = s
                    .channels
                    .iter_mut()
                    .flat_map(|c| [&mut c.read, &mut c.write]);
                for access in channels.chain(s.rooms.iter_mut().map(|r| &mut r.enter)) {
                    if let Access::Only(roles) = access {
                        roles.remove(id);
                    }
                }
                s.roles.len() < before
            }
            Self::GiveRole { role, member, on } => {
                if !s.members.contains(member) || !s.roles.iter().any(|r| r.id == *role) {
                    return false;
                }
                let mut held = s.holders.remove(member).unwrap_or_default();
                let changed = match on {
                    true => held.insert(*role),
                    false => held.remove(role),
                };
                if !held.is_empty() {
                    s.holders.insert(*member, held);
                }
                changed
            }
            Self::Grant { bot, wishes } => {
                // it may have been put out since
                let give = |w: &Wish| {
                    let Wish { role, member, on } = *w;
                    s.bot(bot).is_some()
                        && s.gives(bot, w)
                        && Self::GiveRole { role, member, on }.apply(by, s)
                };
                wishes.iter().map(give).fold(false, |any, done| any | done)
            }
            Self::Past(on) => set(&mut s.past, *on),
            Self::AddBots(bots) => {
                let added = Self::Add(bots.clone()).apply(by, s);
                bots.iter().fold(added, |done, b| mark_bot(s, b) || done)
            }
            Self::Bot { bot, reads_all } => {
                let marked = mark_bot(s, bot);
                let known = s.bots.iter_mut().find(|b| b.id == *bot);
                known.is_some_and(|b| set(&mut b.reads_all, *reads_all)) || marked
            }
        }
    }
}

/// Note that a member is a bot, which reads what is addressed to it. No
/// administrator is one.
fn mark_bot(s: &mut GroupState, bot: &IdentityKey) -> bool {
    let new = s.members.contains(bot) && s.bot(bot).is_none() && s.rank(bot).is_none();
    if new {
        s.bots.push(BotAccess::limited(*bot));
    }
    new
}

/// `by` puts `m` out, if they may.
fn remove(by: &IdentityKey, m: &IdentityKey, s: &mut GroupState) -> bool {
    if !s.members.contains(m) || !s.overrules(by, m) {
        return false;
    }
    s.members.retain(|x| x != m);
    s.holders.remove(m);
    s.bots.retain(|b| b.id != *m);
    s.set_admin(*m, false);
    s.part_from(m);
    // the one they may have had lets them in no more
    s.link = s.link.map(|_| random());
    true
}

/// Change the channels of a group, which keeps one for everyone.
fn channels(s: &mut GroupState, change: impl FnOnce(&mut Vec<Channel>)) -> bool {
    let before = s.channels.clone();
    change(&mut s.channels);
    if !s.has_open_channel() {
        s.channels = before;
        return false;
    }
    s.channels != before
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub state: GroupState,
    /// False for a stranger's invitation until the user takes it.
    pub accepted: bool,
    /// Who told us of it.
    pub by: IdentityKey,
    /// By channel, how many messages are unread.
    pub unread: BTreeMap<String, u32>,
    pub alerts: ConvAlerts,
    pub pinned: bool,
    /// The secrets the group had before its last changes, newest first: they
    /// still open envelopes sealed by members who had not heard of a change.
    pub old_secrets: Vec<[u8; 32]>,
    /// What its members say of themselves.
    pub people: BTreeMap<IdentityKey, Person>,
    /// The number of our last change.
    pub made: u64,
    /// Our last changes and their numbers, until a state has them.
    pub(crate) ours: Vec<(u64, GroupEdit)>,
    /// States of administrators we have not heard of yet, one of each.
    pub(crate) early: Vec<(IdentityKey, GroupState)>,
    /// The states before this one, newest first: a change may have been made
    /// from one of them ([`Group::changed_by`]).
    #[serde(skip)]
    before: Vec<GroupState>,
    /// The secret that someone who is out still has: as long as it is that of
    /// the group, our next message takes other keys.
    pub leaked: Option<[u8; 32]>,
    /// Those of `people` who did not say it themselves: an administrator named
    /// them ([`crate::content::Card`]).
    hearsay: BTreeSet<IdentityKey>,
}

impl Group {
    pub fn new(state: GroupState, by: IdentityKey, accepted: bool) -> Self {
        Self {
            state,
            accepted,
            by,
            unread: BTreeMap::new(),
            alerts: ConvAlerts::default(),
            pinned: false,
            old_secrets: Vec::new(),
            people: BTreeMap::new(),
            made: 0,
            ours: Vec::new(),
            early: Vec::new(),
            before: Vec::new(),
            leaked: None,
            hearsay: BTreeSet::new(),
        }
    }

    /// Change the group, as `me`. Whether it is changed: not if `me` is not
    /// an administrator, or if there is nothing to change.
    pub fn edit(&mut self, me: &IdentityKey, edit: GroupEdit) -> bool {
        let mut state = self.state.clone();
        if state.rank(me).is_none() || !edit.apply(me, &mut state) || self.outgrows(&state) {
            return false;
        }
        let n = self.made.max(state.changes_of(me)) + 1;
        admins::count(&mut state.admins, me, n);
        self.made = n;
        self.ours.push((n, edit));
        if self.ours.len() > OURS_MAX {
            self.ours.remove(0);
        }
        self.update(state);
        true
    }

    /// Whether `new` is more than a message holds, and more than the group is.
    fn outgrows(&self, new: &GroupState) -> bool {
        let size = |s| postcard::to_allocvec(s).map_or(usize::MAX, |s: Vec<u8>| s.len());
        let size_new = size(new);
        size_new > STATE_MAX && size_new > size(&self.state)
    }

    /// Whether `edit` would make the group too large.
    pub fn no_room_for(&self, me: &IdentityKey, edit: &GroupEdit) -> bool {
        let mut state = self.state.clone();
        edit.apply(me, &mut state) && self.outgrows(&state)
    }

    /// A state that `from` sent. Whether it replaced ours; one that comes
    /// before the change that lets `from` make it waits for that change.
    pub fn receive(&mut self, me: &IdentityKey, from: IdentityKey, state: GroupState) -> bool {
        if !self.take(me, from, state) {
            return false;
        }
        loop {
            let now = &self.state;
            self.early.retain(|(_, s)| s.follows(now));
            let ready = |(from, s): &(IdentityKey, GroupState)| s.respects(now, from);
            let Some(i) = self.early.iter().position(ready) else {
                return true;
            };
            let (from, state) = self.early.remove(i);
            self.take(me, from, state);
        }
    }

    fn take(&mut self, me: &IdentityKey, from: IdentityKey, state: GroupState) -> bool {
        if !state.follows(&self.state) {
            return false;
        }
        if !state.respects(&self.state, &from) {
            // of two that wait from one sender, the later one
            let theirs = self.early.iter().position(|(f, _)| *f == from);
            if let Some(i) = theirs {
                if !state.follows(&self.early[i].1) {
                    return false;
                }
                self.early.remove(i);
            }
            if self.early.len() == EARLY_MAX {
                self.early.remove(0);
            }
            self.early.push((from, state));
            return false;
        }
        let known = state.changes_of(me);
        // another device of ours made its own change of this number
        let twice = state.admins == self.state.admins;
        self.ours
            .retain(|(n, _)| *n > known || twice && *n == known);
        self.update(state);
        true
    }

    /// The administrator whose change we lack, for which the state that `from`
    /// sent waits: the first who made more changes there than we know of.
    pub fn lacks(&self, from: &IdentityKey) -> Option<IdentityKey> {
        let (_, waiting) = self.early.iter().find(|(f, _)| f == from)?;
        let mut both = waiting.admins.iter().zip(&self.state.admins);
        let (newer, _) = both.find(|(is, was)| is.id == was.id && is.changes > was.changes)?;
        Some(newer.id).filter(|id| id != from)
    }

    /// Whether the state just received lacks changes of ours.
    pub fn lost(&self) -> bool {
        !self.ours.is_empty()
    }

    /// Make again the changes that the state just received lacks. Whether
    /// that changed anything.
    pub fn redo(&mut self, me: &IdentityKey) -> bool {
        let lost = std::mem::take(&mut self.ours);
        let done = lost.into_iter().map(|(_, e)| self.edit(me, e));
        done.fold(false, |any, changed| any | changed)
    }

    /// Take `state`, keeping the secret it replaces, if any, to open late
    /// envelopes.
    pub fn update(&mut self, state: GroupState) {
        if state.secret != self.state.secret {
            self.old_secrets.insert(0, self.state.secret);
            self.old_secrets.truncate(OLD_SECRETS);
        }
        self.before
            .insert(0, std::mem::replace(&mut self.state, state));
        self.before.truncate(BEFORE_MAX);
        let there: HashSet<_> = self.state.members.iter().collect();
        self.people.retain(|p, _| there.contains(p));
        self.hearsay.retain(|p| there.contains(p));
    }

    /// Whether this change is one we already have, or one that lost against
    /// what we have.
    pub fn is_past(&self, delta: &GroupDelta) -> bool {
        let order = admins::compare(&delta.admins, &self.state.admins);
        order == Ordering::Less || delta.to == self.state.hash()
    }

    /// The state that this change makes, if we had the one it was made from.
    pub fn changed_by(&self, delta: GroupDelta) -> Option<GroupState> {
        let mut known = std::iter::once(&self.state).chain(&self.before);
        let base = known.find(|s| s.hash() == delta.from)?;
        delta.apply(base)
    }

    /// A member says who they are. Whether we knew them otherwise, or not.
    pub fn told(&mut self, id: IdentityKey, person: Person) -> bool {
        self.hearsay.remove(&id);
        let old = self.people.insert(id, person);
        old.as_ref() != self.people.get(&id)
    }

    /// Whether `id` never told us themselves who they are.
    pub fn hearsay(&self, id: &IdentityKey) -> bool {
        !self.people.contains_key(id) || self.hearsay.contains(id)
    }

    /// An administrator tells how a member is called. Whether we knew
    /// otherwise, or not.
    pub fn named(&mut self, id: IdentityKey, name: String) -> bool {
        match self.people.get_mut(&id) {
            Some(p) => std::mem::replace(&mut p.name, name) != self.people[&id].name,
            None => {
                let (picture, status) = (None, None);
                let person = Person {
                    name,
                    picture,
                    status,
                };
                self.people.insert(id, person);
                self.hearsay.insert(id)
            }
        }
    }

    pub fn secrets(&self) -> impl Iterator<Item = &[u8; 32]> {
        std::iter::once(&self.state.secret).chain(&self.old_secrets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::MAX_GONE;
    use std::collections::VecDeque;
    use std::sync::LazyLock;

    static ANN: LazyLock<IdentityKey> = LazyLock::new(random);
    static BOB: LazyLock<IdentityKey> = LazyLock::new(random);
    static EVE: LazyLock<IdentityKey> = LazyLock::new(random);

    /// Ann's group of the three.
    fn group() -> Group {
        let state = GroupState::new("team".into(), *ANN, vec![*ANN, *BOB, *EVE]);
        Group::new(state, *ANN, true)
    }

    fn name(s: &str) -> GroupEdit {
        GroupEdit::Rename(s.into())
    }

    fn admin(member: IdentityKey, on: bool) -> GroupEdit {
        GroupEdit::Admin { member, on }
    }

    fn role(id: RoleId) -> Role {
        Role {
            id,
            name: "helpers".into(),
            color: 0,
            moderates: false,
            by_bots: false,
        }
    }

    fn give(role: RoleId, member: IdentityKey, on: bool) -> GroupEdit {
        GroupEdit::GiveRole { role, member, on }
    }

    fn only(roles: &[RoleId]) -> Access {
        Access::Only(roles.iter().copied().collect())
    }

    /// Ann does these in turn, and each does something or not.
    fn does(g: &mut Group, edits: impl IntoIterator<Item = (GroupEdit, bool)>) {
        for (edit, done) in edits {
            assert_eq!(g.edit(&ANN, edit.clone()), done, "{edit:?}");
        }
    }

    #[test]
    fn who_comes_back_does_not_get_the_secret_of_meanwhile() {
        let mut g = group();
        let first = g.state.secret;
        does(&mut g, [(GroupEdit::Add(vec![random()]), true)]);
        assert_eq!(g.state.secret, first, "new to the group");
        for out in [
            GroupEdit::Remove(*EVE),
            GroupEdit::Left(*EVE),
            GroupEdit::Ban(*EVE),
        ] {
            let ban = matches!(out, GroupEdit::Ban(_));
            does(&mut g, [(out, true)]);
            let meanwhile = g.state.secret;
            assert_eq!(g.state.gone, [*EVE.first_chunk::<4>().unwrap()]);
            does(&mut g, [(GroupEdit::Add(vec![random()]), true)]);
            assert_eq!(g.state.secret, meanwhile);
            if ban {
                does(&mut g, [(GroupEdit::Unban(*EVE), true)]);
            }
            does(&mut g, [(GroupEdit::Add(vec![*EVE]), true)]);
            assert_ne!(g.state.secret, meanwhile);
            assert!(g.state.gone.is_empty() && g.state.era == 0);
        }
        // past so many, they are no longer told apart
        g.state.gone = vec![[0; 4]; MAX_GONE - 1];
        does(&mut g, [(GroupEdit::Remove(*EVE), true)]);
        assert_eq!((g.state.gone.len(), g.state.era), (MAX_GONE, 0));
        does(&mut g, [(GroupEdit::Remove(*BOB), true)]);
        assert_eq!((g.state.gone.len(), g.state.era), (0, 1));
    }

    #[test]
    fn a_group_fits_in_a_message() {
        let mut g = group();
        let many = |n: usize| (0..n).map(|_| random()).collect::<Vec<IdentityKey>>();
        g.edit(
            &ANN,
            GroupEdit::Picture(Some(Arc::new(vec![1; crate::picture::PICTURE_MAX]))),
        );
        does(&mut g, [(GroupEdit::Add(many(MAX_MEMBERS)), true)]);
        assert_eq!(g.state.members.len(), MAX_MEMBERS);
        let ids: Vec<RoleId> = (0..MAX_ROLES as u32).map(|n| 60_000 + n).collect();
        g.state.roles = ids.iter().map(|id| role(*id)).collect();
        let held: BTreeSet<_> = ids[..3].iter().copied().collect();
        g.state.holders = g.state.members.iter().map(|m| (*m, held.clone())).collect();
        g.state
            .channels
            .extend((1..MAX_CHANNELS).map(|n| (&*format!("channel-{n}")).into()));
        g.state.banned = many(MAX_BANNED);
        g.state.gone = vec![[1; 4]; MAX_GONE];
        does(&mut g, [(name("still fits"), true)]);
        assert!(postcard::to_allocvec(&g.state).unwrap().len() < STATE_MAX);

        // no more than that, but it can still shrink
        let all: BTreeSet<_> = ids.iter().copied().collect();
        g.state.holders = g.state.members.iter().map(|m| (*m, all.clone())).collect();
        let longer = name("a longer name than it had before");
        assert!(g.no_room_for(&ANN, &longer));
        does(&mut g, [(longer, false), (GroupEdit::Remove(*EVE), true)]);
        assert!(!g.no_room_for(&ANN, &name("x")));
    }

    #[test]
    fn a_link_does_not_outlive_the_role_of_who_it_may_name() {
        let mut g = group();
        let link = |g: &Group| g.state.link;
        does(&mut g, [(admin(*BOB, true), true)]);
        assert_eq!(link(&g), None, "there was none");
        does(&mut g, [(GroupEdit::Link(Some([7; 16])), true)]);
        does(
            &mut g,
            [(admin(*EVE, true), true), (admin(*EVE, true), false)],
        );
        assert_eq!(link(&g), Some([7; 16]), "nobody lost the role");
        does(&mut g, [(admin(*EVE, false), true)]);
        let after = link(&g);
        assert!(after.is_some() && after != Some([7; 16]));
        assert!(
            g.edit(&BOB, admin(*BOB, false)),
            "nor the one who gives it up"
        );
        assert!(link(&g).is_some() && link(&g) != after);
    }

    #[test]
    fn who_is_banned_is_not_added_again() {
        let mut g = group();
        assert!(g.edit(&ANN, GroupEdit::Link(Some([7; 16]))));
        let (secret, gone) = (g.state.secret, random());
        does(
            &mut g,
            [
                (GroupEdit::Ban(*ANN), false),
                (GroupEdit::Ban(*EVE), true),
                (GroupEdit::Ban(*EVE), false),
                (GroupEdit::Ban(gone), true),
                (GroupEdit::Add(vec![*EVE]), false),
            ],
        );
        assert_eq!(g.state.members, [*ANN, *BOB]);
        assert!(g.state.secret != secret && g.state.link != Some([7; 16]));
        does(
            &mut g,
            [
                (GroupEdit::Unban(*EVE), true),
                (GroupEdit::Unban(*EVE), false),
                (GroupEdit::Add(vec![*EVE]), true),
                (admin(*BOB, true), true),
            ],
        );
        assert_eq!(g.state.banned, [gone]);
        assert!(!g.edit(&BOB, GroupEdit::Ban(*ANN)), "she named him");
        for _ in 0..MAX_BANNED {
            assert!(g.edit(&ANN, GroupEdit::Ban(random())));
        }
        assert_eq!(g.state.banned.len(), MAX_BANNED);
        assert!(!g.state.banned.contains(&gone), "the first is forgotten");
    }

    #[test]
    fn a_group_keeps_a_channel_for_everyone_and_a_voice_room() {
        let mut g = group();
        let channel = |name: &str, read| Channel {
            read,
            ..name.into()
        };
        let room = |name: &str, enter| Room {
            name: name.into(),
            enter,
        };
        does(
            &mut g,
            [
                (GroupEdit::SetChannel(channel("general", only(&[]))), false),
                (GroupEdit::AddChannel("staff".into()), true),
                (GroupEdit::AddChannel("staff".into()), false),
                (GroupEdit::SetChannel(channel("staff", only(&[]))), true),
                (GroupEdit::SetChannel(channel("staff", only(&[]))), false),
                (GroupEdit::SetChannel(channel("none", only(&[]))), false),
                (GroupEdit::RemoveChannel("general".into()), false),
                (GroupEdit::RemoveChannel("staff".into()), true),
                (GroupEdit::RemoveRoom("general".into()), false),
                (GroupEdit::AddRoom(String::new()), false),
                (GroupEdit::AddRoom("games".into()), true),
                (GroupEdit::AddRoom("games".into()), false),
                (GroupEdit::SetRoom(room("games", only(&[]))), true),
                (GroupEdit::SetRoom(room("games", only(&[]))), false),
                (GroupEdit::SetRoom(room("none", only(&[]))), false),
                (GroupEdit::RemoveRoom("none".into()), false),
                (GroupEdit::RemoveRoom("general".into()), true),
                (GroupEdit::Past(true), false),
                (GroupEdit::Past(false), true),
            ],
        );
        assert_eq!(g.state.channels, ["general".into()]);
        assert_eq!(g.state.rooms, [room("games", only(&[]))]);
        for n in 1..MAX_ROOMS {
            assert!(g.edit(&ANN, GroupEdit::AddRoom(n.to_string())));
        }
        assert!(!g.edit(&ANN, GroupEdit::AddRoom("more".into())));
    }

    #[test]
    fn a_role_goes_with_what_it_opened() {
        let mut g = group();
        let renamed = |id| Role {
            name: "guests".into(),
            ..role(id)
        };
        let unnamed = Role {
            name: String::new(),
            ..role(3)
        };
        let staff = Channel {
            read: only(&[1, 2]),
            write: only(&[1]),
            ..Channel::from("staff")
        };
        let room = Room {
            name: "general".into(),
            enter: only(&[1]),
        };
        does(
            &mut g,
            [
                (GroupEdit::SetRole(unnamed), false),
                (GroupEdit::SetRole(role(1)), true),
                (GroupEdit::SetRole(role(1)), false),
                (GroupEdit::SetRole(role(2)), true),
                (GroupEdit::SetRole(renamed(2)), true),
                (give(1, *BOB, true), true),
                (give(1, *BOB, true), false),
                (give(2, *BOB, true), true),
                (give(1, *EVE, true), true),
                (give(1, random(), true), false),
                (give(9, *BOB, true), false),
                (give(2, *EVE, false), false),
                (GroupEdit::AddChannel("staff".into()), true),
                (GroupEdit::SetChannel(staff), true),
                (GroupEdit::SetRoom(room), true),
                (GroupEdit::RemoveRole(1), true),
                (GroupEdit::RemoveRole(1), false),
            ],
        );
        assert_eq!(g.state.roles, [renamed(2)]);
        assert_eq!(g.state.holders, [(*BOB, [2].into())].into());
        let staff = &g.state.channels[1];
        assert_eq!((&staff.read, &staff.write), (&only(&[2]), &only(&[])));
        assert_eq!(g.state.rooms[0].enter, only(&[]));
        does(&mut g, [(give(2, *BOB, false), true)]);
        assert!(g.state.holders.is_empty());

        for gone in [GroupEdit::Remove, GroupEdit::Left] {
            does(&mut g, [(give(2, *BOB, true), true), (gone(*BOB), true)]);
            assert!(g.state.holders.is_empty());
            does(&mut g, [(GroupEdit::Add(vec![*BOB]), true)]);
        }
        for id in 3..=MAX_ROLES as RoleId + 1 {
            assert!(g.edit(&ANN, GroupEdit::SetRole(role(id))));
        }
        assert!(!g.edit(&ANN, GroupEdit::SetRole(role(0))));
    }

    #[test]
    fn only_newer_states_from_an_administrator_are_taken() {
        let mut g = group();
        let old = g.state.clone();
        assert!(!g.edit(&BOB, name("mine")), "a member");
        assert!(!g.edit(&ANN, name("team")), "nothing new");
        let mut anns = g.clone();
        assert!(anns.edit(&ANN, name("crew")));
        let new = anns.state;
        assert!(!g.receive(&EVE, *BOB, new.clone()), "from a member");
        assert_eq!(g.state.name, "team");
        assert!(g.receive(&EVE, *ANN, new.clone()));
        assert!(!g.receive(&EVE, *ANN, new), "again");
        assert!(!g.receive(&EVE, *ANN, old), "rollback");
        assert_eq!(g.state.name, "crew");
        assert_eq!(g.state.changes_of(&ANN), 2);
    }

    #[test]
    fn administrators_do_what_their_rank_lets_them() {
        let mut g = group();
        for (by, edit, done) in [
            (*ANN, admin(*ANN, false), false),   // the only one
            (*ANN, admin([9; 32], true), false), // not a member
            (*ANN, admin(*BOB, true), true),
            (*ANN, admin(*BOB, true), false),
            (*BOB, admin(*ANN, false), false),
            (*BOB, GroupEdit::Remove(*ANN), false),
            (*BOB, GroupEdit::Remove(*BOB), false),
            (*BOB, admin(*EVE, true), true),
            (*EVE, admin(*BOB, false), false),
            (*EVE, admin(*EVE, false), true),
            (*BOB, GroupEdit::Remove(*EVE), true),
            (*ANN, admin(*ANN, false), true),
            (*BOB, GroupEdit::Remove(*ANN), true),
        ] {
            assert_eq!(g.edit(&by, edit.clone()), done, "{edit:?}");
        }
        assert_eq!(g.state.members, [*BOB]);
        assert_eq!(g.state.active().collect::<Vec<_>>(), [&*BOB]);
    }

    #[test]
    fn only_the_last_changes_are_made_again() {
        let mut g = group();
        for n in 0..=OURS_MAX {
            assert_eq!(g.ours.len(), n);
            g.edit(&ANN, name(&n.to_string()));
        }
        assert_eq!(g.ours.len(), OURS_MAX);
        assert_eq!(g.ours[0].1, name("1"), "the oldest is forgotten");
    }

    #[test]
    fn who_goes_takes_neither_the_secret_nor_the_link() {
        let mut g = group();
        assert!(g.edit(&ANN, GroupEdit::Link(Some([7; 16]))));
        let mut secrets = vec![g.state.secret];
        assert!(g.edit(&ANN, GroupEdit::Left(*EVE)));
        assert_eq!(g.state.link, Some([7; 16]), "they may come back");
        secrets.insert(0, g.state.secret);
        assert!(!g.edit(&ANN, GroupEdit::Left(*EVE)));
        assert!(g.edit(&ANN, GroupEdit::Remove(*BOB)));
        assert!(!g.edit(&ANN, GroupEdit::Remove(*BOB)));
        assert!(g.state.link.is_some_and(|l| l != [7; 16]));
        assert_eq!(g.old_secrets, secrets);
        assert_eq!(g.secrets().count(), 3);
        assert!(g.edit(&ANN, GroupEdit::Link(None)));
        assert!(g.edit(&ANN, GroupEdit::Add(vec![*EVE, *EVE])));
        assert!(g.edit(&ANN, GroupEdit::Remove(*EVE)));
        assert_eq!((g.state.link, &g.state.members[..]), (None, &[*ANN][..]));
        assert_eq!(g.old_secrets.len(), OLD_SECRETS);
    }

    #[test]
    fn a_secret_that_a_lost_device_knows_is_changed_once() {
        let mut g = group();
        assert!(g.edit(&ANN, GroupEdit::Link(Some([7; 16]))));
        let old = g.state.secret;
        assert!(!g.edit(&BOB, GroupEdit::Rekey(old)), "a member");
        assert!(g.edit(&ANN, GroupEdit::Rekey(old)));
        let new = g.state.clone();
        assert!(new.secret != old && new.link != Some([7; 16]));
        assert!(new.link.is_some());
        assert!(!g.edit(&ANN, GroupEdit::Rekey(old)));
        assert_eq!(g.state, new);
    }

    #[test]
    fn two_devices_of_an_administrator_agree() {
        // which of the two gives way is a matter of luck
        for _ in 0..16 {
            let mut one = group();
            let (mut two, mut eves) = (one.clone(), one.clone());
            assert!(one.edit(&ANN, name("crew")));
            for g in [&mut two, &mut eves] {
                assert!(g.receive(&ANN, *ANN, one.state.clone()));
            }
            assert!(one.edit(&ANN, GroupEdit::AddChannel("news".into())));
            assert!(two.edit(&ANN, name("band")));
            assert_eq!(one.state.admins, two.state.admins);
            let (a, b) = (one.state.clone(), two.state.clone());
            assert!(eves.receive(&EVE, *ANN, a.clone()));
            assert_eq!(eves.receive(&EVE, *ANN, b.clone()), b.follows(&a));
            let (kept, lost, winner) = match b.follows(&a) {
                true => (&mut two, &mut one, b),
                false => (&mut one, &mut two, a),
            };
            assert!(!kept.receive(&ANN, *ANN, lost.state.clone()));
            assert!(lost.receive(&ANN, *ANN, winner.clone()));
            assert!(!lost.receive(&ANN, *ANN, winner));
            // it makes its change again, and only that one
            assert!(lost.lost() && lost.redo(&ANN));
            for g in [kept, &mut eves] {
                assert!(g.receive(&ANN, *ANN, lost.state.clone()));
                assert_eq!(g.state.name, "band");
                assert_eq!(g.state.channels, ["general", "news"].map(Channel::from));
            }
        }
    }

    #[test]
    fn a_state_waits_for_the_one_it_was_made_from() {
        let (mut anns, mut eves) = (group(), group());
        anns.edit(&ANN, admin(*BOB, true));
        let first = anns.state.clone();
        let mut bobs = group();
        assert!(bobs.receive(&BOB, *ANN, first.clone()));
        bobs.edit(&BOB, name("crew"));
        assert!(!eves.receive(&EVE, *BOB, bobs.state.clone()), "is he one?");
        bobs.edit(&BOB, name("band"));
        assert!(!eves.receive(&EVE, *BOB, bobs.state.clone()));
        assert_eq!(eves.early.len(), 1, "his last");
        assert!(eves.receive(&EVE, *ANN, first));
        assert_eq!(eves.state, bobs.state);
        assert!(eves.early.is_empty());
        for n in 0..=EARLY_MAX as u8 {
            let mut state = eves.state.clone();
            state.admins[0].changes += 1;
            assert!(!eves.receive(&EVE, [100 + n; 32], state));
        }
        assert_eq!(eves.early.len(), EARLY_MAX);
        assert_eq!(eves.early[0].0, [101; 32]);
    }

    #[test]
    fn a_change_lost_to_another_is_made_again() {
        let mut anns = group();
        anns.edit(&ANN, admin(*BOB, true));
        let mut bobs = group();
        bobs.receive(&BOB, *ANN, anns.state.clone());
        assert!(!bobs.lost());
        // both at once
        anns.edit(&ANN, name("crew"));
        bobs.edit(&BOB, GroupEdit::AddChannel("side".into()));
        bobs.edit(&BOB, name("band"));
        assert!(!anns.receive(&ANN, *BOB, bobs.state.clone()));
        assert!(bobs.receive(&BOB, *ANN, anns.state.clone()));
        assert_eq!(bobs.state.name, "crew");
        assert!(bobs.lost() && bobs.redo(&BOB));
        assert!(anns.receive(&ANN, *BOB, bobs.state.clone()));
        assert_eq!(anns.state, bobs.state);
        assert_eq!(anns.state.name, "band");
        assert_eq!(anns.state.channels, ["general", "side"].map(Channel::from));
        // what Bob did before is not done again over what Ann does next
        anns.edit(&ANN, name("team"));
        bobs.receive(&BOB, *ANN, anns.state.clone());
        assert!(!bobs.lost() && !bobs.redo(&BOB));
        assert_eq!(bobs.state.name, "team");
    }

    /// The members of a group and what is on its way between each two of
    /// them, which arrives in order.
    struct World {
        groups: Vec<Group>,
        wires: Vec<Vec<VecDeque<GroupState>>>,
        rng: u64,
    }

    impl World {
        const N: usize = 5;

        fn id(i: usize) -> IdentityKey {
            [i as u8 + 1; 32]
        }

        fn new(seed: u64) -> Self {
            let members = (0..Self::N).map(Self::id).collect();
            let state = GroupState::new("team".into(), Self::id(0), members);
            let group = Group::new(state, Self::id(0), true);
            Self {
                groups: vec![group; Self::N],
                wires: vec![vec![VecDeque::new(); Self::N]; Self::N],
                rng: seed,
            }
        }

        /// xorshift: enough to vary the order of events, and repeatable.
        fn below(&mut self, n: usize) -> usize {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            (self.rng >> 32) as usize % n
        }

        fn broadcast(&mut self, i: usize) {
            for j in (0..Self::N).filter(|j| *j != i) {
                self.wires[i][j].push_back(self.groups[i].state.clone());
            }
        }

        fn change(&mut self) {
            let (i, member, n) = (self.below(Self::N), self.below(Self::N), self.below(4));
            let edit = match self.below(8) {
                0 => name(&n.to_string()),
                1 => GroupEdit::AddChannel(n.to_string()),
                2 => GroupEdit::RemoveChannel(n.to_string()),
                3 => GroupEdit::SetRole(role(n as RoleId)),
                4 => GroupEdit::RemoveRole(n as RoleId),
                5 => give(n as RoleId, Self::id(member), self.below(2) == 0),
                k => admin(Self::id(member), k == 6),
            };
            if self.groups[i].edit(&Self::id(i), edit) {
                self.broadcast(i);
            }
        }

        /// One state arrives. Whether there was one.
        fn deliver(&mut self) -> bool {
            let busy: Vec<_> = (0..Self::N * Self::N)
                .map(|k| (k / Self::N, k % Self::N))
                .filter(|(i, j)| !self.wires[*i][*j].is_empty())
                .collect();
            if busy.is_empty() {
                return false;
            }
            let (i, j) = busy[self.below(busy.len())];
            let state = self.wires[i][j].pop_front().unwrap();
            let me = Self::id(j);
            let g = &mut self.groups[j];
            if g.receive(&me, Self::id(i), state) && g.lost() && g.redo(&me) {
                self.broadcast(j);
            }
            true
        }
    }

    #[test]
    fn all_members_end_with_the_same_group() {
        for seed in 1..=2000 {
            let mut w = World::new(seed * 0x9e37_79b9);
            for _ in 0..40 {
                match w.below(3) {
                    0 => w.change(),
                    _ => {
                        w.deliver();
                    }
                }
            }
            let mut left = 10_000;
            while w.deliver() {
                left -= 1;
                assert!(left > 0, "seed {seed}: it never ends");
            }
            let first = &w.groups[0].state;
            assert!(first.active().next().is_some());
            for g in &w.groups {
                assert_eq!(g.state, *first, "seed {seed}");
            }
        }
    }

    #[test]
    fn a_bot_is_marked_once_and_forgotten_as_it_goes() {
        let bots = |g: &Group| g.state.bots.iter().map(|b| b.id).collect::<Vec<_>>();
        let reads_all = |bot, reads_all| GroupEdit::Bot { bot, reads_all };
        let (mut g, dan) = (group(), random());
        does(
            &mut g,
            [
                (GroupEdit::Add(vec![dan]), true),
                (GroupEdit::AddBots(vec![*BOB, *EVE]), true),
                (GroupEdit::AddBots(vec![*BOB]), false),
                (GroupEdit::AddBots(vec![*ANN]), false),
                (reads_all(*ANN, true), false),
                (reads_all(*BOB, false), false),
                (reads_all(*BOB, true), true),
                (admin(*BOB, true), false),
            ],
        );
        assert_eq!(bots(&g), [*BOB, *EVE]);
        does(&mut g, [(GroupEdit::Remove(*BOB), true)]);
        assert_eq!(bots(&g), [*EVE]);
        // with nobody else to run the group, a bot does, as a person would
        does(
            &mut g,
            [
                (GroupEdit::Remove(dan), true),
                (GroupEdit::AddBots(vec![*BOB]), true),
                (admin(*BOB, true), false),
                (admin(*EVE, true), true),
            ],
        );
        assert_eq!(bots(&g), [*BOB]);
        assert!(g.state.rank(&EVE).is_some(), "the first of them");
    }

    #[test]
    fn of_two_states_that_wait_from_one_sender_the_later_is_kept() {
        let mut g = group();
        does(&mut g, [(admin(*BOB, true), true)]);
        let (mut bob, first) = (g.clone(), g.state.clone());
        // Bob makes two changes of what Ann has yet to tell
        does(&mut g, [(name("hers"), true)]);
        bob.state = g.state.clone();
        let mut his = Vec::new();
        for called in ["one", "two"] {
            assert!(bob.edit(&BOB, name(called)));
            his.push(bob.state.clone());
        }
        for order in [[0, 1], [1, 0]] {
            let mut eve = Group::new(first.clone(), *ANN, true);
            for i in order {
                assert!(!eve.receive(&EVE, *BOB, his[i].clone()));
                assert_eq!(eve.lacks(&BOB), Some(*ANN), "her change, that Bob built on");
            }
            assert_eq!(eve.early.len(), 1);
            assert!(eve.receive(&EVE, *ANN, g.state.clone()));
            assert_eq!(eve.state.name, "two");
            assert_eq!(eve.lacks(&BOB), None, "nothing waits");
        }
        // a state that no change of someone else explains asks nobody
        let (mut was, mut odd) = (first.clone(), first);
        was.admins[1].active = false;
        odd.admins[1].changes = 9;
        let mut eve = Group::new(was, *ANN, true);
        assert!(!eve.receive(&EVE, *BOB, odd));
        assert_eq!(eve.early.len(), 1);
        assert_eq!(eve.lacks(&BOB), None, "no change but his own");
        assert_eq!(eve.lacks(&ANN), None, "she sent nothing");
    }

    #[test]
    fn a_change_that_we_have_or_that_lost_is_past() {
        let first = group();
        let (mut ours, mut theirs) = (first.clone(), first.clone());
        does(&mut ours, [(name("ours"), true)]);
        does(&mut theirs, [(name("theirs"), true), (name("more"), true)]);
        let delta = |g: &Group| GroupDelta::between(&first.state, &g.state).unwrap();
        assert!(!first.is_past(&delta(&ours)));
        assert!(ours.is_past(&delta(&ours)), "had");
        assert!(theirs.is_past(&delta(&ours)), "lost");
        assert!(!ours.is_past(&delta(&theirs)));
    }

    #[test]
    fn a_group_that_is_too_large_does_not_grow() {
        let mut g = group();
        g.state.name = "a".repeat(STATE_MAX);
        let called = |n: usize| name(&"b".repeat(n));
        assert!(g.no_room_for(&ANN, &called(STATE_MAX + 1)));
        assert!(!g.no_room_for(&ANN, &called(STATE_MAX)), "no larger");
        assert!(!g.no_room_for(&ANN, &called(STATE_MAX - 1)));
        // one that fills a message to the last byte still fits
        let size = |g: &Group| postcard::to_allocvec(&g.state).unwrap().len();
        let room = 2 * STATE_MAX - size(&g);
        g.state.name = "a".repeat(room - 1);
        assert_eq!(size(&g), STATE_MAX - 1);
        assert!(!g.no_room_for(&ANN, &called(room)));
        assert!(g.no_room_for(&ANN, &called(room + 1)));
    }

    #[test]
    fn a_name_that_is_told_again_changes_nothing() {
        let mut g = group();
        assert!(g.named(*BOB, "Bob".into()));
        assert!(!g.named(*BOB, "Bob".into()));
        assert!(g.named(*BOB, "Robert".into()));
        assert!(g.hearsay(&BOB) && g.hearsay(&EVE));
        let bob = g.people[&*BOB].clone();
        assert!(!g.told(*BOB, bob), "the same, from themselves");
        assert!(!g.hearsay(&BOB));
    }
}
