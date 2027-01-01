//! What changed in a group, for members who have the state from before: a
//! large group is not sent whole to everyone each time something is renamed.

use crate::admins::Admin;
use crate::content::GroupState;
use crate::rights::{BotAccess, Channel, Role, RoleId, Room};
use hearth_crypto::sender_key::GroupId;
use hearth_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::Hash;
use std::sync::Arc;

/// Makes a state of the one it was made from. What is `None` did not change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupDelta {
    pub group: GroupId,
    /// The state it applies to ([`GroupState::hash`]).
    pub from: [u8; 32],
    /// The state it makes.
    pub to: [u8; 32],
    /// All of them: they say which of two states is the later one.
    pub admins: Vec<Admin>,
    name: Option<String>,
    picture: Option<Option<Arc<Vec<u8>>>>,
    channels: Option<Vec<Channel>>,
    rooms: Option<Vec<Room>>,
    roles: Option<Vec<Role>>,
    secret: Option<[u8; 32]>,
    lifetime: Option<Option<u32>>,
    link: Option<Option<[u8; 16]>>,
    past: Option<bool>,
    members: Listed<IdentityKey>,
    banned: Listed<IdentityKey>,
    gone: Listed<[u8; 4]>,
    era: Option<u32>,
    /// Whose roles are others, without any for who has none left.
    holders: BTreeMap<IdentityKey, BTreeSet<RoleId>>,
    bots: Option<Vec<BotAccess>>,
}

/// Who went out of a list, and who came at its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Listed<T> {
    out: Vec<T>,
    new: Vec<T>,
}

impl<T: Copy + Eq + Hash> Listed<T> {
    fn between(old: &[T], new: &[T]) -> Self {
        let missing = |from: &[T], all: &[T]| {
            let there: HashSet<_> = from.iter().collect();
            all.iter().filter(|m| !there.contains(m)).copied().collect()
        };
        Self {
            out: missing(new, old),
            new: missing(old, new),
        }
    }

    fn apply(self, list: &mut Vec<T>) {
        if !self.out.is_empty() {
            let out: HashSet<_> = self.out.into_iter().collect();
            list.retain(|m| !out.contains(m));
        }
        list.extend(self.new);
    }
}

/// `new`, if it is not the same.
fn changed<T: Clone + PartialEq>(old: &T, new: &T) -> Option<T> {
    (old != new).then(|| new.clone())
}

fn set<T>(old: &mut T, new: Option<T>) {
    if let Some(new) = new {
        *old = new;
    }
}

impl GroupDelta {
    /// What makes `new` of `old`, unless it cannot be said so.
    pub fn between(old: &GroupState, new: &GroupState) -> Option<Self> {
        let none = BTreeSet::new();
        let held = |s: &GroupState, m: &IdentityKey| s.holders.get(m).unwrap_or(&none).clone();
        let holders = old.holders.keys().chain(new.holders.keys());
        let holders = holders.filter(|m| old.holders.get(*m) != new.holders.get(*m));
        let delta = Self {
            group: new.id,
            from: old.hash(),
            to: new.hash(),
            admins: new.admins.clone(),
            name: changed(&old.name, &new.name),
            picture: changed(&old.picture, &new.picture),
            channels: changed(&old.channels, &new.channels),
            rooms: changed(&old.rooms, &new.rooms),
            roles: changed(&old.roles, &new.roles),
            secret: changed(&old.secret, &new.secret),
            lifetime: changed(&old.lifetime, &new.lifetime),
            link: changed(&old.link, &new.link),
            past: changed(&old.past, &new.past),
            members: Listed::between(&old.members, &new.members),
            banned: Listed::between(&old.banned, &new.banned),
            gone: Listed::between(&old.gone, &new.gone),
            era: changed(&old.era, &new.era),
            holders: holders.map(|m| (*m, held(new, m))).collect(),
            bots: changed(&old.bots, &new.bots),
        };
        delta.clone().apply(old).is_some().then_some(delta)
    }

    /// The state it makes of `old`, if that is the one it was made from.
    pub fn apply(self, old: &GroupState) -> Option<GroupState> {
        let mut s = old.clone();
        s.admins = self.admins;
        set(&mut s.name, self.name);
        set(&mut s.picture, self.picture);
        set(&mut s.channels, self.channels);
        set(&mut s.rooms, self.rooms);
        set(&mut s.roles, self.roles);
        set(&mut s.secret, self.secret);
        set(&mut s.lifetime, self.lifetime);
        set(&mut s.link, self.link);
        set(&mut s.past, self.past);
        set(&mut s.bots, self.bots);
        self.members.apply(&mut s.members);
        self.banned.apply(&mut s.banned);
        self.gone.apply(&mut s.gone);
        set(&mut s.era, self.era);
        for (m, held) in self.holders {
            match held.is_empty() {
                true => s.holders.remove(&m),
                false => s.holders.insert(m, held),
            };
        }
        (s.hash() == self.to).then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::{Group, GroupEdit};
    use hearth_crypto::prims::random;

    #[test]
    fn a_change_makes_the_new_state_of_the_old_one() {
        let ann = random();
        let mut members: Vec<IdentityKey> = (0..200).map(|_| random()).collect();
        members.push(ann);
        let (bob, eve, other, new) = (members[0], members[7], members[20], random());
        let mut g = Group::new(GroupState::new("team".into(), ann, members), ann, true);
        let role = Role {
            id: 1,
            name: "helpers".into(),
            color: 0,
            moderates: true,
            by_bots: false,
        };
        let give = |on| GroupEdit::GiveRole {
            role: 1,
            member: bob,
            on,
        };
        for edit in [
            GroupEdit::Rename("others".into()),
            GroupEdit::Picture(Some(Arc::new(vec![1]))),
            GroupEdit::Picture(None),
            GroupEdit::Lifetime(Some(60)),
            GroupEdit::Lifetime(None),
            GroupEdit::Link(Some([1; 16])),
            GroupEdit::Add(vec![new]),
            GroupEdit::AddBots(vec![random()]),
            GroupEdit::Bot {
                bot: new,
                reads_all: true,
            },
            GroupEdit::SetRole(role),
            give(true),
            give(false),
            give(true),
            GroupEdit::Remove(bob),
            GroupEdit::Ban(eve),
            GroupEdit::Unban(eve),
            GroupEdit::Add(vec![eve]),
            GroupEdit::Admin {
                member: other,
                on: true,
            },
            GroupEdit::AddChannel("side".into()),
            GroupEdit::RemoveChannel("general".into()),
            GroupEdit::AddRoom("games".into()),
            GroupEdit::RemoveRole(1),
            GroupEdit::Past(false),
        ] {
            let old = g.state.clone();
            assert!(g.edit(&ann, edit.clone()), "{edit:?}");
            let delta = GroupDelta::between(&old, &g.state).expect("it can be said");
            let size = postcard::to_allocvec(&delta).unwrap().len();
            assert!(size < 500, "{edit:?} takes {size} bytes");
            assert_eq!(delta.clone().apply(&old), Some(g.state.clone()));
            assert_eq!(delta.apply(&GroupState::new("a".into(), ann, vec![])), None);
        }
    }

    #[test]
    fn members_in_another_order_take_the_whole_state() {
        let (a, b) = (random(), random());
        let old = GroupState::new("team".into(), a, vec![a, b]);
        let new = GroupState {
            members: vec![b, a],
            ..old.clone()
        };
        assert_eq!(GroupDelta::between(&old, &new), None);
    }
}
