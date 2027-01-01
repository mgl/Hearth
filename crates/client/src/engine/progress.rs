//! What a large group takes time for: each member is written to alone, to be
//! invited, or to be given the key that opens what we write. The user is told
//! how far it is, once it lasts.

use super::*;
use std::collections::VecDeque;

/// What takes less than this is not told: it would only blink.
const SLOW: Duration = Duration::from_secs(1);
/// How often it is looked at.
const EVERY: Duration = Duration::from_millis(250);

/// Members of a group who are being written to, one by one.
struct Round {
    group: GroupId,
    step: GroupStep,
    left: BTreeSet<IdentityKey>,
    total: usize,
    since: Instant,
}

/// What goes out after the rest: a message to someone does not wait for the
/// thousand of a large group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Turn {
    First,
    /// Of a large group, in order.
    Crowd,
    /// Who the members of a large group are, which is long: what is written
    /// there does not wait for it.
    Names,
}

#[derive(Default)]
pub(super) struct Rounds {
    all: Vec<Round>,
    told: HashMap<GroupId, GroupProgress>,
    looked: Option<Instant>,
    /// Requests of the outbox that let others go first.
    turns: HashMap<u32, Turn>,
    /// Those that take someone through a step.
    steps: HashMap<u32, GroupStep>,
}

fn step_of(content: &DirectContent) -> Option<GroupStep> {
    match content {
        DirectContent::GroupState(_) => Some(GroupStep::Inviting),
        DirectContent::SenderKey(_) => Some(GroupStep::GivingKeys),
        _ => None,
    }
}

impl Rounds {
    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty() && self.told.is_empty()
    }

    pub(super) fn turn(&self, req: u32) -> Turn {
        self.turns.get(&req).copied().unwrap_or(Turn::First)
    }

    pub(super) fn answered(&mut self, req: u32) {
        self.turns.remove(&req);
        self.steps.remove(&req);
    }

    /// Some of the outbox was dropped.
    pub(super) fn keep(&mut self, outbox: &VecDeque<OutboxItem>) {
        let there: HashSet<_> = outbox.iter().map(|o| o.req).collect();
        self.turns.retain(|req, _| there.contains(req));
        self.steps.retain(|req, _| there.contains(req));
    }

    /// What to tell of a group: its invitations go before our keys.
    fn of(&self, g: &GroupId, now: Instant) -> Option<GroupProgress> {
        let slow = |r: &&Round| r.group == *g && now.duration_since(r.since) >= SLOW;
        let r = self.all.iter().filter(slow).min_by_key(|r| r.step)?;
        Some(GroupProgress {
            step: r.step,
            done: r.total - r.left.len(),
            total: r.total,
        })
    }
}

impl Engine {
    /// What the outbox has `from` there on goes out in its `turn`.
    pub(super) fn takes_turn(&mut self, from: usize, turn: Turn) {
        if turn != Turn::First {
            let last = self.st.outbox.iter().skip(from);
            self.rounds.turns.extend(last.map(|o| (o.req, turn)));
        }
    }

    /// What the outbox has `from` there on is `content` alone.
    pub(super) fn takes_step(&mut self, from: usize, content: &DirectContent) {
        if let Some(step) = step_of(content) {
            let last = self.st.outbox.iter().skip(from);
            self.rounds.steps.extend(last.map(|o| (o.req, step)));
        }
    }

    /// When `content` goes out. All that needs the state of a large group
    /// comes after it.
    pub(super) fn turn_of(&self, content: &DirectContent) -> Turn {
        let large = |g: &GroupId| {
            let state = self.st.groups.get(g).map(|gr| &gr.state);
            state.is_some_and(GroupState::is_large)
        };
        let crowd = match content {
            DirectContent::Cards { .. } => return Turn::Names,
            DirectContent::GroupState(state) => state.is_large(),
            // the name of the key is that of the group, or of a channel
            DirectContent::SenderKey(k) => {
                let has = |gr: &Group| gr.state.is_large() && gr.state.keys().contains(&k.group);
                self.st.groups.values().any(has)
            }
            DirectContent::GroupChanged(d) => large(&d.group),
            DirectContent::Member { group, .. }
            | DirectContent::Past { group, .. }
            | DirectContent::ToBot { group, .. }
            | DirectContent::GroupLeave { group } => large(group),
            _ => false,
        };
        if crowd { Turn::Crowd } else { Turn::First }
    }

    /// `people` of a group are written to one by one, out of `total`.
    pub(super) fn follow(
        &mut self,
        group: GroupId,
        step: GroupStep,
        people: impl IntoIterator<Item = IdentityKey>,
        total: usize,
    ) {
        let busy = self.waiting_for(step);
        let mut left: BTreeSet<_> = people.into_iter().collect();
        left.retain(|p| self.is_among(p, &busy));
        if left.is_empty() {
            return;
        }
        let same = |r: &&mut Round| (r.group, r.step) == (group, step);
        match self.rounds.all.iter_mut().find(same) {
            Some(r) => {
                r.left.append(&mut left);
                r.total = match step {
                    GroupStep::Inviting => r.total + total,
                    GroupStep::GivingKeys => total,
                }
                .max(r.left.len());
            }
            None => self.rounds.all.push(Round {
                group,
                step,
                left,
                total,
                since: Instant::now(),
            }),
        }
    }

    /// Those who are still to go through this step, people or devices. Of
    /// whom the relay knows nothing, nobody knows when they come: they are
    /// not waited for.
    fn waiting_for(&self, step: GroupStep) -> HashSet<IdentityKey> {
        let steps = &self.rounds.steps;
        let sent = self
            .st
            .outbox
            .iter()
            .filter(|o| steps.get(&o.req) == Some(&step));
        let plain = self.st.pending_plain.iter().filter(|(p, waits)| {
            let asked = !self.anon_connected || self.inflight.contains(*p);
            asked && waits.iter().any(|w| step_of(&w.content) == Some(step))
        });
        sent.map(|o| o.to[0].0)
            .chain(plain.map(|(p, _)| *p))
            .collect()
    }

    fn is_among(&self, person: &IdentityKey, all: &HashSet<IdentityKey>) -> bool {
        all.contains(person) || self.devices_of(person).iter().any(|d| all.contains(d))
    }

    /// Tell how far each group is, if it changed since.
    pub(super) fn rounds_go_on(&mut self, now: Instant) {
        let looked = |at: Instant| now.duration_since(at) < EVERY;
        if self.rounds.is_empty() || self.rounds.looked.is_some_and(looked) {
            return;
        }
        let steps = [GroupStep::Inviting, GroupStep::GivingKeys];
        let busy = steps.map(|s| self.waiting_for(s));
        let mut rounds = std::mem::take(&mut self.rounds);
        rounds.looked = Some(now);
        rounds.all.retain_mut(|r| {
            let busy = &busy[r.step as usize];
            r.left.retain(|p| self.is_among(p, busy));
            !r.left.is_empty() && self.st.groups.contains_key(&r.group)
        });
        let told = rounds.told.keys();
        let groups: BTreeSet<_> = rounds
            .all
            .iter()
            .map(|r| &r.group)
            .chain(told)
            .copied()
            .collect();
        for g in groups {
            let progress = rounds.of(&g, now);
            let before = match progress {
                Some(p) => rounds.told.insert(g, p),
                None => rounds.told.remove(&g),
            };
            if progress != before {
                self.emit(Event::GroupProgress(g, progress));
            }
        }
        self.rounds = rounds;
    }

    /// A window opens: tell it again.
    pub(super) fn tell_rounds(&self) {
        for (g, p) in &self.rounds.told {
            self.emit(Event::GroupProgress(*g, Some(*p)));
        }
    }
}
