//! What people and conversations are called.

use super::*;

/// How the client core shows a name that someone gave themselves.
pub(super) fn doubted(name: &str) -> String {
    format!("{name} (?)")
}

impl HearthApp {
    pub(super) fn name_of(&self, id: &IdentityKey) -> String {
        if *id == self.me {
            return if self.display_name.is_empty() {
                t!("Me").into()
            } else {
                self.display_name.clone()
            };
        }
        self.contacts
            .get(id)
            .map(|c| &c.name)
            .or_else(|| self.blocked.get(id))
            .cloned()
            .or_else(|| self.name_in_groups(id))
            .unwrap_or_else(|| short(id))
    }

    /// Whether they have a name of ours, whatever they call themselves.
    pub(super) fn knows(&self, id: &IdentityKey) -> bool {
        *id == self.me || self.contacts.contains_key(id) || self.blocked.contains_key(id)
    }

    /// What someone we do not know calls themselves in a group, with a doubt:
    /// they could take the name of anyone.
    fn name_in_groups(&self, id: &IdentityKey) -> Option<String> {
        self.own_name(id).map(|name| doubted(&name))
    }

    /// What someone calls themselves in a group.
    pub(super) fn own_name(&self, id: &IdentityKey) -> Option<String> {
        let mut people = self.groups.values().flat_map(|g| &g.people);
        let (_, who) = people.find(|(p, who)| p == id && !who.name.is_empty())?;
        Some(who.name.clone())
    }

    /// Whether a stranger waits there for an answer.
    pub(super) fn is_request(&self, conv: ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(&p).is_some_and(|c| !c.accepted),
            ConvId::Group(g) => self.groups.get(&g).is_some_and(|g| !g.accepted),
        }
    }

    pub(super) fn conv_title(&self, conv: &ConvId) -> String {
        match conv {
            ConvId::Direct(p) => self.name_of(p),
            ConvId::Group(g) => self.groups.get(g).map_or_default(|g| g.name.clone()),
        }
    }
}
