//! A group of several people, each with an engine, for the tests of what they
//! may do there.

use super::super::devices::tests::{carry, two_devices};
use super::*;

/// The role of those who moderate, and another.
pub(super) const HELPER: RoleId = 1;
pub(super) const GUEST: RoleId = 2;

/// Those of [`Club::all`].
pub(super) const ANN: usize = 0;
pub(super) const BOB: usize = 1;
pub(super) const EVE: usize = 2;
pub(super) const TOM: usize = 3;
/// Of Bob too.
pub(super) const BOBS_PHONE: usize = 4;

/// Ann's group, where Bob is a moderator and Eve a member. Tom knows them, and
/// is not in it.
pub(super) struct Club {
    pub all: Vec<Bench>,
    pub g: GroupId,
}

pub(super) fn only(roles: &[RoleId]) -> Access {
    Access::Only(roles.iter().copied().collect())
}

impl Club {
    pub async fn new(what: &str) -> Self {
        let one = |who: &str| Bench::new(&format!("{what}-{who}"));
        let (bob, phone) = two_devices(what);
        let mut c = Self {
            all: vec![one("ann"), bob, one("eve"), one("tom"), phone],
            g: [0; 16],
        };
        for b in &mut c.all {
            b.online();
        }
        for i in 0..c.all.len() {
            for j in 0..c.all.len() {
                let Ok([a, b]) = c.all.get_disjoint_mut([i, j]) else {
                    continue;
                };
                if a.e.me() != b.e.me() && b.e.st.root.is_some() {
                    a.gets_devices_of(b);
                    a.e.ensure_contact(b.e.me(), true);
                }
            }
        }
        for i in 0..c.all.len() {
            for j in 0..c.all.len() {
                if let Ok([a, b]) = c.all.get_disjoint_mut([i, j]) {
                    a.gets_keys_of(b);
                }
            }
        }
        let members = vec![c.id(BOB), c.id(EVE)];
        let name = "Club".into();
        c.does(ANN, Command::CreateGroup { name, members }).await;
        c.g = *c.all[ANN].e.st.groups.keys().next().unwrap();
        for (id, moderates) in [(HELPER, true), (GUEST, false)] {
            let role = Command::SetRole {
                group: c.g,
                id: Some(id),
                name: id.to_string(),
                color: 1,
                moderates,
                by_bots: false,
            };
            c.does(ANN, role).await;
        }
        c.give(HELPER, BOB, true).await;
        c
    }

    pub fn id(&self, who: usize) -> IdentityKey {
        self.all[who].e.me()
    }

    pub fn conv(&self) -> ConvId {
        ConvId::Group(self.g)
    }

    pub async fn carry(&mut self) {
        let mut all: Vec<_> = self.all.iter_mut().collect();
        carry(&mut all).await;
    }

    /// `who` does it, and all hear of it. Whether they were told of an error.
    pub async fn does(&mut self, who: usize, c: Command) -> bool {
        self.told(who);
        self.all[who].e.command(c);
        let failed = self.told(who).iter().any(|e| matches!(e, Event::Error(_)));
        self.carry().await;
        failed
    }

    pub fn told(&mut self, who: usize) -> Vec<Event> {
        std::iter::from_fn(|| self.all[who].events.try_recv().ok()).collect()
    }

    pub async fn give(&mut self, role: RoleId, who: usize, on: bool) {
        let (group, member) = (self.g, self.id(who));
        let id = role;
        self.does(
            ANN,
            Command::GiveRole {
                group,
                id,
                member,
                on,
            },
        )
        .await;
    }

    pub async fn channel(&mut self, name: &str, read: Access, write: Access) {
        let (group, name) = (self.g, name.to_string());
        let add = Command::AddChannel {
            group,
            name: name.clone(),
        };
        self.does(ANN, add).await;
        let set = Command::SetChannelAccess {
            group,
            name,
            read,
            write,
        };
        assert!(!self.does(ANN, set).await);
    }

    /// The message that `who` writes, if they may.
    pub async fn says(&mut self, who: usize, channel: &str, body: &str) -> Option<MsgId> {
        let conv = self.conv();
        let refused = self
            .does(
                who,
                Command::SendText {
                    conv,
                    channel: Some(channel.into()),
                    body: body.into(),
                    reply: None,
                },
            )
            .await;
        let last = self.all[who].e.st.history.get(&conv)?.iter();
        let last = last.rev().find(|m| m.body == body);
        last.map(|m| m.id).filter(|_| !refused)
    }

    pub fn message(&self, who: usize, id: &MsgId) -> Option<&MessageView> {
        let h = self.all[who].e.st.history.get(&self.conv())?;
        h.iter().find(|m| m.id == *id)
    }

    /// What `who` has of the group, `-` for each message that was deleted.
    pub fn texts(&self, who: usize) -> Vec<&str> {
        let h = self.all[who].e.st.history.get(&self.conv());
        let h = h.into_iter().flatten();
        h.map(|m| match m.removed {
            Some(_) => {
                assert!(m.body.is_empty() && m.reactions.is_empty() && m.pin.is_none());
                "-"
            }
            None => &m.body[..],
        })
        .collect()
    }

    pub fn state(&self, who: usize) -> Option<&GroupState> {
        self.all[who].e.st.groups.get(&self.g).map(|gr| &gr.state)
    }

    pub fn view(&self, who: usize) -> GroupView {
        self.all[who].e.group_view(&self.g).unwrap()
    }

    /// Those in the group, as `who` knows it.
    pub fn members(&self, who: usize) -> Vec<usize> {
        let members = &self.state(who).unwrap().members;
        let there = |i: &usize| members.contains(&self.id(*i));
        (ANN..=TOM).filter(there).collect()
    }
}
