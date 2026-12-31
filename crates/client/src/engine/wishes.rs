//! Roles that bots give and take back: those an administrator left to them
//! ([`GroupState::gives`]).
//!
//! A bot does not change the group: it tells the administrators, and one of
//! them does. So that they do not all do it at once, the first named is the
//! first to, and the others after them, unless it is done by then. Those that
//! come in the same second make one change.

use super::*;
use crate::group::Wish;

/// To hear of more of them.
const GATHER: Duration = Duration::from_secs(1);
/// What an administrator leaves to each one before them.
const EACH: Duration = Duration::from_secs(3);
/// Before we do what was asked while we were away: what was done since is
/// still to come.
const CAUGHT_UP: Duration = Duration::from_secs(30);

struct Held {
    group: GroupId,
    bot: IdentityKey,
    wish: Wish,
    due: Instant,
}

#[derive(Default)]
pub(super) struct Wishes(Vec<Held>);

impl Wishes {
    pub(super) fn has_more(&self) -> bool {
        !self.0.is_empty()
    }

    #[cfg(test)]
    pub(super) fn all_due(&mut self) {
        let now = Instant::now();
        self.0.iter_mut().for_each(|h| h.due = now);
    }
}

/// How long an administrator waits, for what was asked that long ago.
fn wait(rank: usize, asked: Duration) -> Duration {
    let before = u32::try_from(rank).unwrap_or(u32::MAX);
    let turn = GATHER.saturating_add(EACH.saturating_mul(before));
    let late = asked > CAUGHT_UP;
    turn + if late { CAUGHT_UP } else { Duration::ZERO }
}

impl Engine {
    pub(super) fn give_role(&mut self, g: GroupId, wish: Wish) {
        let me = self.me();
        let state = self.st.groups.get(&g).map(|gr| &gr.state);
        let Some(state) = state.filter(|s| s.bot(&me).is_some()) else {
            let Wish { role, member, on } = wish;
            self.edit_group(g, GroupEdit::GiveRole { role, member, on });
            return;
        };
        if !state.gives(&me, &wish) {
            self.error(text!("Bots may not give this role to this person."));
            return;
        }
        // even what is so already: what was asked before may not be done yet
        if !self.may_send(ConvId::Group(g), 1.0) {
            return;
        }
        let state = &self.st.groups[&g].state;
        for admin in state.active().copied().collect::<Vec<_>>() {
            self.send_direct(admin, DirectContent::Wish { group: g, wish }, None);
        }
    }

    /// `bot` asks us for this, as we are an administrator.
    pub(super) fn wished(&mut self, bot: IdentityKey, ts: u64, group: GroupId, wish: Wish) {
        let me = self.me();
        let Some(state) = self.st.groups.get(&group).map(|gr| &gr.state) else {
            return;
        };
        let rank = state.active().position(|a| *a == me);
        let (Some(rank), true) = (rank, state.gives(&bot, &wish) && state.bot(&bot).is_some())
        else {
            return;
        };
        let done = state.holds(&wish) == wish.on;
        if !self.takes(ConvId::Group(group), bot, 1.0, ts) {
            return;
        }
        // the last one says how it is to be
        let same =
            |h: &Held| h.group == group && (h.wish.role, h.wish.member) == (wish.role, wish.member);
        self.wishes.0.retain(|h| !same(h));
        if !done {
            let asked = Duration::from_millis(now_millis().saturating_sub(ts));
            self.wishes.0.push(Held {
                group,
                bot,
                wish,
                due: Instant::now() + wait(rank, asked),
            });
        }
    }

    /// The group changed: what is done by now is not done again, even if it
    /// is undone later.
    pub(super) fn forget_wishes(&mut self, g: &GroupId) {
        let state = self.st.groups.get(g).map(|gr| &gr.state);
        let open = |h: &Held| state.is_some_and(|s| s.holds(&h.wish) != h.wish.on);
        self.wishes.0.retain(|h| h.group != *g || open(h));
    }

    pub(super) fn grant_wishes(&mut self, now: Instant) {
        while let Some(first) = self.wishes.0.iter().find(|h| h.due <= now) {
            let (group, bot) = (first.group, first.bot);
            let due = |h: &mut Held| h.group == group && h.bot == bot && h.due <= now;
            let wishes = self.wishes.0.extract_if(.., due).map(|h| h.wish).collect();
            self.grant(group, bot, wishes);
        }
    }

    fn grant(&mut self, g: GroupId, bot: IdentityKey, wishes: Vec<Wish>) {
        let me = self.me();
        let state = self.st.groups.get(&g).map(|gr| &gr.state);
        if state.is_some_and(|s| s.rank(&me).is_some()) {
            self.edit_group(g, GroupEdit::Grant { bot, wishes });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn administrators_take_turns() {
        let secs = |rank, asked| wait(rank, Duration::from_secs(asked)).as_secs();
        assert_eq!([secs(0, 0), secs(1, 30), secs(2, 0)], [1, 4, 7]);
        assert_eq!([secs(0, 31), secs(1, 60)], [31, 34]);
    }
}
