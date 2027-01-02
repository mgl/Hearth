//! Who may do what in a group: its channels, its voice rooms and its roles.
//!
//! Everything is decided from [`GroupState`], the same for all members: each
//! app checks what the others do, since the relay knows nothing of groups.
//! Only administrators change that state. A moderator, who does not, acts by
//! messages that each member checks ([`GroupState::moderates`]).

use crate::content::GroupState;
use crate::group::Wish;
use clos_crypto::prims::sha256;
use clos_crypto::sender_key::GroupId;
use clos_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Names a role within its group, whatever it is called.
pub type RoleId = u32;

/// Colors a role may have ([`Role::color`]).
pub const ROLE_COLORS: u8 = 8;

/// A name given to some members, and what comes with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub id: RoleId,
    pub name: String,
    /// One of [`ROLE_COLORS`]; the app says which.
    pub color: u8,
    /// They may delete the messages of members, and remove and ban them.
    pub moderates: bool,
    /// Bots may give it, and take it back: never one that moderates.
    pub by_bots: bool,
}

/// Whom something is for. Administrators always are among them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    #[default]
    Everyone,
    /// Those with one of these roles: without any, administrators alone.
    Only(BTreeSet<RoleId>),
}

/// A member that is a bot. It is in no call, and gets what is addressed to
/// it: its commands, its name, answers to what it said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAccess {
    pub id: IdentityKey,
    /// It gets the messages of the channels as the others do.
    pub reads_all: bool,
}

impl BotAccess {
    /// As it is when it comes.
    pub fn limited(id: IdentityKey) -> Self {
        Self {
            id,
            reads_all: false,
        }
    }
}

/// A text channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    /// The others do not get its messages. Its name is no secret: it is in the
    /// state that all members have.
    pub read: Access,
    /// Of those who read it.
    pub write: Access,
}

/// A voice room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    pub enter: Access,
}

/// One that everyone may use.
impl From<&str> for Channel {
    fn from(name: &str) -> Self {
        Self {
            name: name.into(),
            read: Access::Everyone,
            write: Access::Everyone,
        }
    }
}

impl From<&str> for Room {
    fn from(name: &str) -> Self {
        Self {
            name: name.into(),
            enter: Access::Everyone,
        }
    }
}

impl GroupState {
    pub fn channel(&self, name: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.name == name)
    }

    pub fn room(&self, name: &str) -> Option<&Room> {
        self.rooms.iter().find(|r| r.name == name)
    }

    fn has_role(&self, who: &IdentityKey, pred: impl Fn(&Role) -> bool) -> bool {
        let held = self.holders.get(who);
        held.is_some_and(|held| self.roles.iter().any(|r| held.contains(&r.id) && pred(r)))
    }

    fn admits(&self, who: &IdentityKey, access: &Access) -> bool {
        self.members.contains(who) && self.let_in(who, access)
    }

    /// The same for a member.
    fn let_in(&self, who: &IdentityKey, access: &Access) -> bool {
        match access {
            Access::Everyone => true,
            Access::Only(roles) => {
                self.rank(who).is_some() || self.has_role(who, |r| roles.contains(&r.id))
            }
        }
    }

    pub fn bot(&self, who: &IdentityKey) -> Option<&BotAccess> {
        self.bots.iter().find(|b| b.id == *who)
    }

    /// Whether `who` gets the messages of this channel.
    pub fn reads(&self, who: &IdentityKey, channel: &str) -> bool {
        self.bot(who).is_none_or(|b| b.reads_all) && self.hears(who, channel)
    }

    /// The members who get the messages of this channel ([`Self::reads`]).
    pub fn readers(&self, channel: &Channel) -> impl Iterator<Item = IdentityKey> {
        let limited = self.bots.iter().filter(|b| !b.reads_all);
        let limited: BTreeSet<_> = limited.map(|b| b.id).collect();
        let members = self.members.iter();
        members
            .filter(move |m| !limited.contains(*m) && self.let_in(m, &channel.read))
            .copied()
    }

    /// Whether `who` may be told what is addressed to them in this channel.
    pub fn hears(&self, who: &IdentityKey, channel: &str) -> bool {
        self.channel(channel)
            .is_some_and(|c| self.admits(who, &c.read))
    }

    /// Whether `who` may write in this channel, and pin its messages.
    pub fn writes(&self, who: &IdentityKey, channel: &str) -> bool {
        self.channel(channel)
            .is_some_and(|c| self.admits(who, &c.read) && self.admits(who, &c.write))
    }

    /// Whether `who` may enter this voice room.
    pub fn enters(&self, who: &IdentityKey, room: &str) -> bool {
        self.bot(who).is_none() && self.room(room).is_some_and(|r| self.admits(who, &r.enter))
    }

    /// Whether `by` may delete the messages of `whom`, remove and ban them: an
    /// administrator, unless `whom` is one named before them; a moderator, if
    /// `whom` is neither. `whom` may be gone already.
    pub fn moderates(&self, by: &IdentityKey, whom: &IdentityKey) -> bool {
        if self.rank(by).is_some() {
            return by != whom && self.overrules(by, whom);
        }
        let moderator = |who| self.has_role(who, |r| r.moderates);
        self.members.contains(by) && moderator(by) && self.rank(whom).is_none() && !moderator(whom)
    }

    /// The members that `by` moderates.
    pub fn moderated(&self, by: &IdentityKey) -> Vec<IdentityKey> {
        // mostly nobody, which one look says
        if !self.moderates(by, &[0; 32]) {
            return Vec::new();
        }
        let under = self.members.iter().filter(|m| self.moderates(by, m));
        under.copied().collect()
    }

    /// Whether `by` may have this done: an administrator, and a bot for a
    /// role left to bots. A bot gives none to itself nor to another.
    pub fn gives(&self, by: &IdentityKey, wish: &Wish) -> bool {
        let Some(role) = self.roles.iter().find(|r| r.id == wish.role) else {
            return false;
        };
        let left = role.by_bots && !role.moderates && self.bot(&wish.member).is_none();
        self.members.contains(&wish.member)
            && (self.rank(by).is_some() || self.bot(by).is_some() && left)
    }

    /// Whether the person of `wish` has its role.
    pub fn holds(&self, wish: &Wish) -> bool {
        let held = self.holders.get(&wish.member);
        held.is_some_and(|held| held.contains(&wish.role))
    }

    /// What the sender keys of a channel go by. Those of all the channels that
    /// everyone reads are the group's own. Any other has its own keys: who has
    /// a key reads all that it seals, wherever they find it.
    pub fn key_of(&self, channel: &Channel) -> GroupId {
        if channel.read == Access::Everyone {
            return self.id;
        }
        let name = channel.name.as_bytes();
        let hash = sha256(&[b"hearth-channel-v1", &self.id, name]);
        *hash.first_chunk().expect("it is longer")
    }

    /// Whether every member reads what the sender keys of this name seal.
    /// If not, some member has the secret of the group without these keys.
    pub fn all_read(&self, key: &GroupId) -> bool {
        let sealed = self.channels.iter().filter(|c| self.key_of(c) == *key);
        let mut sealed = sealed.peekable();
        // those of a channel that is gone seal nothing
        sealed.peek().is_none() || sealed.all(|c| self.readers(c).count() == self.members.len())
    }

    /// All the names of sender keys in this group.
    pub fn keys(&self) -> BTreeSet<GroupId> {
        let channels = self.channels.iter().map(|c| self.key_of(c));
        channels.chain([self.id]).collect()
    }

    /// Whether some channel is for everyone, and stays so for new members.
    pub fn has_open_channel(&self) -> bool {
        self.channels.iter().any(|c| c.read == Access::Everyone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_crypto::prims::random;

    const MODERATOR: RoleId = 1;
    const GUEST: RoleId = 2;

    fn role(id: RoleId, moderates: bool) -> Role {
        Role {
            id,
            name: id.to_string(),
            color: 0,
            moderates,
            by_bots: false,
        }
    }

    /// Two administrators, two moderators, a guest and a member; and the group.
    fn group() -> ([IdentityKey; 6], GroupState) {
        let all: [IdentityKey; 6] = std::array::from_fn(|_| random());
        let mut s = GroupState::new("team".into(), all[0], all.to_vec());
        s.set_admin(all[1], true);
        s.roles = vec![role(MODERATOR, true), role(GUEST, false)];
        for (who, r) in [(2, MODERATOR), (3, MODERATOR), (4, GUEST)] {
            s.holders.insert(all[who], [r].into());
        }
        (all, s)
    }

    /// Who may, among `all`.
    fn may(all: &[IdentityKey], can: impl Fn(&IdentityKey) -> bool) -> Vec<usize> {
        (0..all.len()).filter(|i| can(&all[*i])).collect()
    }

    #[test]
    fn a_channel_is_for_those_it_names_and_administrators() {
        let (all, mut s) = group();
        let only = |roles: &[RoleId]| Access::Only(roles.iter().copied().collect());
        for (read, write, readers, writers) in [
            (Access::Everyone, Access::Everyone, 0..6, 0..6),
            (Access::Everyone, only(&[]), 0..6, 0..2),
            (only(&[]), Access::Everyone, 0..2, 0..2),
            (only(&[MODERATOR]), Access::Everyone, 0..4, 0..4),
            (only(&[MODERATOR, GUEST]), only(&[MODERATOR]), 0..5, 0..4),
            (only(&[MODERATOR]), only(&[GUEST]), 0..4, 0..2),
            (only(&[9]), Access::Everyone, 0..2, 0..2),
        ] {
            s.channels[0].read = read.clone();
            s.channels[0].write = write;
            s.rooms[0].enter = read;
            let readers: Vec<_> = readers.collect();
            assert_eq!(may(&all, |w| s.reads(w, "general")), readers);
            assert_eq!(may(&all, |w| s.enters(w, "general")), readers);
            let writers: Vec<_> = writers.collect();
            assert_eq!(may(&all, |w| s.writes(w, "general")), writers);
            assert!(!s.reads(&random(), "general"), "not a member");
        }
        s.channels[0] = "general".into();
        assert!(!s.reads(&all[0], "none") && !s.writes(&all[0], "none"));
        assert!(!s.enters(&all[0], "none"));
    }

    #[test]
    fn moderators_act_on_members_and_administrators_on_moderators() {
        let (all, mut s) = group();
        for (by, on) in [
            (0, vec![1, 2, 3, 4, 5]),
            (1, vec![2, 3, 4, 5]),
            (2, vec![4, 5]),
            (3, vec![4, 5]),
            (4, vec![]),
            (5, vec![]),
        ] {
            assert_eq!(may(&all, |w| s.moderates(&all[by], w)), on, "{by}");
            let under: Vec<_> = on.iter().map(|i| all[*i]).collect();
            assert_eq!(s.moderated(&all[by]), under);
        }
        assert!(s.moderates(&all[2], &random()), "who is gone");
        s.members.retain(|m| *m != all[2]);
        assert!(!s.moderates(&all[2], &all[5]), "gone themselves");
    }

    #[test]
    fn a_channel_for_some_has_its_own_keys() {
        let (_, mut s) = group();
        s.channels.push("side".into());
        assert_eq!(s.keys(), [s.id].into());
        s.channels[0].write = Access::Only([].into());
        assert_eq!(s.keys(), [s.id].into(), "all read it");
        s.channels[1].read = Access::Only([].into());
        let side = s.key_of(&s.channels[1]);
        assert_eq!(s.keys(), [s.id, side].into());
        assert!(s.has_open_channel());
        s.channels[0].read = Access::Only([].into());
        assert_ne!(s.key_of(&s.channels[0]), side);
        assert!(!s.has_open_channel());
        let other = GroupState { id: random(), ..s };
        assert_ne!(other.key_of(&other.channels[1]), side);
    }
}
