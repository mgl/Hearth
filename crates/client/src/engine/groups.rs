//! What the administrator changes in a group.

use super::*;

/// Channels of a group, at most.
pub(super) const MAX_CHANNELS: usize = 50;

impl Engine {
    /// Change a group we administer and tell its members, unless `change`
    /// has nothing to change. Whether it did.
    pub(super) fn edit_group(
        &mut self,
        g: GroupId,
        change: impl FnOnce(&mut GroupState) -> bool,
    ) -> bool {
        let me = self.me();
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return false;
        };
        if gr.state.admin != me {
            self.error("Only the admin can change the group.");
            return false;
        }
        if !change(&mut gr.state) {
            return false;
        }
        gr.state.version += 1;
        self.dirty = true;
        self.broadcast_group(&g);
        self.emit_group(&g);
        true
    }

    pub(super) fn broadcast_group(&mut self, g: &GroupId) {
        let Some(state) = self.st.groups.get(g).map(|gr| gr.state.clone()) else {
            return;
        };
        self.tell_own(&Own::Group(state.clone()));
        for m in state.members.clone() {
            self.send_direct(m, DirectContent::GroupState(state.clone()), None);
        }
    }

    pub(super) fn rename_group(&mut self, g: GroupId, name: &str) {
        let name = clean(name, 64, false);
        self.edit_group(g, |s| {
            let new = !name.is_empty() && name != s.name;
            if new {
                s.name = name;
            }
            new
        });
    }

    pub(super) fn add_members(&mut self, g: GroupId, members: Vec<IdentityKey>) {
        self.edit_group(g, |s| {
            let before = s.members.len();
            for m in members {
                if !s.members.contains(&m) && s.members.len() < MAX_RECIPIENTS {
                    s.members.push(m);
                }
            }
            s.members.len() > before
        });
    }

    pub(super) fn transfer_admin(&mut self, g: GroupId, member: IdentityKey) {
        self.edit_group(g, |s| {
            let other = s.admin != member && s.members.contains(&member);
            if other {
                s.admin = member;
            }
            other
        });
    }

    pub(super) fn add_channel(&mut self, g: GroupId, name: &str) {
        let name = clean(name, 32, false).to_lowercase().replace(' ', "-");
        self.edit_group(g, |s| {
            let new =
                !name.is_empty() && !s.channels.contains(&name) && s.channels.len() < MAX_CHANNELS;
            if new {
                s.channels.push(name);
            }
            new
        });
    }

    pub(super) fn remove_channel(&mut self, g: GroupId, name: &str) {
        let removed = self.edit_group(g, |s| {
            let before = s.channels.len();
            if before > 1 {
                s.channels.retain(|c| c != name);
            }
            s.channels.len() < before
        });
        if removed {
            self.forget_channels(&g);
        }
    }

    /// Forget the messages of the channels a group no longer has.
    pub(super) fn forget_channels(&mut self, g: &GroupId) {
        let conv = ConvId::Group(*g);
        let (Some(gr), Some(h)) = (self.st.groups.get(g), self.st.history.get(&conv)) else {
            return;
        };
        let there = |c: &String| gr.state.channels.contains(c);
        let gone = h.iter().filter(|m| !m.channel.iter().all(there));
        for id in gone.map(|m| m.id).collect::<Vec<_>>() {
            self.delete(conv, id);
        }
    }
}
