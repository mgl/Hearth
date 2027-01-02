//! Groups in which people cannot each write to all the others: a member of a
//! large one ([`GroupState::is_large`]) who joins, changes picture or enters a
//! voice room would otherwise need a session with everyone there.
//!
//! What everyone is to know is said once, as a group message, by those who
//! write there. The others are known by the name they gave to whoever let them
//! in, which that administrator tells the group ([`Card`]).

use super::*;
use crate::content::Card;
use crate::delta::GroupDelta;

/// Bytes of [`Card`]s in one envelope, about.
pub(super) const CARDS_AT_ONCE: usize = 48 << 10;
/// Whoever does not follow a change asks this often at most for the group as
/// it is.
const ASK_EVERY: Duration = Duration::from_secs(60);
/// What telling the whole group about someone, or sending someone the whole
/// group, takes of what they may send.
const CARD_COST: f64 = 10.0;
/// The names of those who join a large group are told together, this long
/// after the first: hundreds may come at once.
const CARDS_WAIT: Duration = Duration::from_secs(2);

/// Who to name to a group, and when.
pub(super) struct Newcomers {
    who: HashSet<IdentityKey>,
    /// Those who are to be told who all the others are.
    new: BTreeSet<IdentityKey>,
    at: Instant,
}

/// As many of them in each envelope as fit.
pub(super) fn in_parts(cards: Vec<Card>) -> Vec<Vec<Card>> {
    let mut size = 0;
    let mut parts: Vec<Vec<Card>> = Vec::new();
    for c in cards {
        let more = encode(&c).map_or(0, |e| e.len());
        size += more;
        match parts.last_mut().filter(|_| size <= CARDS_AT_ONCE) {
            Some(part) => part.push(c),
            None => {
                size = more;
                parts.push(vec![c]);
            }
        }
    }
    parts
}

impl Engine {
    /// Say `content` to all the members of a group.
    pub(super) fn group_tell(&mut self, g: GroupId, content: GroupContent) {
        let me = self.me();
        let Some(state) = self.st.groups.get(&g).map(|gr| &gr.state) else {
            return;
        };
        let others = state.members.iter().filter(|m| **m != me).copied();
        self.group_tell_to(g, others.collect(), content);
    }

    /// Say `content` to these members of a group.
    pub(super) fn group_tell_to(
        &mut self,
        group: GroupId,
        to: Vec<IdentityKey>,
        content: GroupContent,
    ) {
        let Some(state) = self.st.groups.get(&group).map(|gr| &gr.state) else {
            return;
        };
        // a bot that does not read the group has none of its keys
        let limited = state.bots.iter().filter(|b| !b.reads_all);
        let limited: HashSet<_> = limited.map(|b| b.id).collect();
        let (bots, others): (Vec<_>, _) = to.into_iter().partition(|m| limited.contains(m));
        let brief = matches!(content, GroupContent::Voice(_));
        for bot in bots.into_iter().filter(|_| !brief) {
            let content = content.clone();
            self.send_direct(bot, DirectContent::ToBot { group, content }, None);
        }
        self.seal_to(group, group, others, content, None);
    }

    // ------------------------------------------------------------- changes

    /// Tell the members of a group that was `before` what changed in it.
    pub(super) fn tell_change(&mut self, before: &GroupState, now: &GroupState) {
        let Some(delta) = GroupDelta::between(before, now) else {
            return self.tell_members(now, &now.members);
        };
        let there: HashSet<_> = before.members.iter().collect();
        let (known, new): (Vec<_>, Vec<_>) = now.members.iter().partition(|m| there.contains(m));
        self.tell_members(now, &new);
        let (invited, all) = (new, now.members.len() - known.len());
        self.follow(now.id, GroupStep::Inviting, invited, all);
        if before.secret == now.secret {
            let me = self.me();
            let others: Vec<_> = known.into_iter().filter(|m| *m != me).collect();
            self.group_tell_to(now.id, others, GroupContent::Changed(Box::new(delta)));
            return;
        }
        // whoever is no longer there has all it takes to read the group
        for m in known {
            self.send_direct(m, DirectContent::GroupChanged(delta.clone()), None);
        }
    }

    /// `from` changed a group.
    pub(super) fn group_delta(&mut self, from: IdentityKey, delta: GroupDelta) {
        let g = delta.group;
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        if gr.is_past(&delta) {
            return;
        }
        if let Some(state) = gr.changed_by(delta) {
            return self.group_state(from, state);
        }
        // made from a state that we never had
        self.ask_group(g, from);
    }

    /// Ask `whom`, who changed a group, for all of it, as it is.
    pub(super) fn ask_group(&mut self, g: GroupId, whom: IdentityKey) {
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        let now = Instant::now();
        self.asked.retain(|_, at| now - *at < ASK_EVERY);
        if gr.state.members.contains(&whom) && !self.asked.contains_key(&(g, whom)) {
            self.asked.insert((g, whom), now);
            self.send_direct(whom, DirectContent::WhichGroup { group: g }, None);
        }
    }

    /// `from` does not follow our changes of a group.
    pub(super) fn which_group(&mut self, from: IdentityKey, g: GroupId) {
        let me = self.me();
        let state = self.st.groups.get(&g).map(|gr| gr.state.clone());
        let Some(state) = state.filter(|s| s.rank(&me).is_some() && s.members.contains(&from))
        else {
            return;
        };
        if self.takes(ConvId::Group(g), from, CARD_COST, now_millis()) {
            self.send_direct(from, DirectContent::GroupState(state), None);
        }
    }

    // -------------------------------------------------------------- people

    /// Who we are, as the members of a group are told.
    fn ourselves(&self) -> GroupContent {
        GroupContent::Member {
            name: self.st.display_name.clone(),
            picture: self.st.picture.clone(),
            status: self.st.status.clone(),
            commands: self.st.bot.clone(),
        }
    }

    /// Whether all the members of a group have what it takes to read us.
    pub(super) fn heard_in(&self, g: &GroupId) -> bool {
        self.st.own_keys.contains_key(g)
    }

    /// Say who we are to a large group: to all of it if we write there, or
    /// else to whoever tells the others our name.
    pub(super) fn tell_crowd(&mut self, g: &GroupId, hello: bool) {
        let me = self.me();
        let Some(gr) = self.st.groups.get(g) else {
            return;
        };
        if self.heard_in(g) || gr.state.rank(&me).is_some() {
            let who = self.ourselves();
            return self.group_tell(*g, who);
        }
        let runs = |p: &IdentityKey| *p != me && gr.state.rank(p).is_some();
        let host = Some(gr.by).filter(runs);
        let host = host.or_else(|| gr.state.active().find(|p| runs(p)).copied());
        if let Some(host) = host {
            self.tell_member(host, *g, hello);
        }
    }

    /// We write in a group for the first time with this key, which `new` are
    /// being given: they learn who we are. `first` if nobody had it.
    pub(super) fn show_ourselves(
        &mut self,
        g: GroupId,
        key: GroupId,
        new: Vec<IdentityKey>,
        first: bool,
    ) {
        let large = self.st.groups.get(&g).is_some_and(|gr| gr.state.is_large());
        if !large || self.st.display_name.is_empty() {
            return;
        }
        if first {
            let who = self.ourselves();
            self.seal_to(g, key, new, who, None);
        } else {
            for m in new {
                self.tell_member(m, g, false);
            }
        }
    }

    fn card(&self, id: &IdentityKey, name: &str) -> Card {
        let commands = match *id == self.me() {
            true => self.st.bot.as_ref(),
            false => self.st.bots.get(id),
        };
        Card {
            id: *id,
            name: name.into(),
            commands: commands.cloned(),
        }
    }

    /// `from` says who they are to us, an administrator of a large group:
    /// tell the others, and `from` who these are, if they are `new`.
    pub(super) fn pass_card(&mut self, from: IdentityKey, g: GroupId, new: bool, changed: bool) {
        let me = self.me();
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        if !gr.state.is_large() || gr.state.rank(&me).is_none() {
            return;
        }
        if !new && !changed || !self.takes(ConvId::Group(g), from, CARD_COST, now_millis()) {
            return;
        }
        // One who comes alone learns it at once. Each of a thousand who come
        // together would be told of a thousand.
        let alone = new && !self.newcomers.contains_key(&g);
        let cards = if alone { self.cards_of(&g) } else { Vec::new() };
        let newcomers = self.newcomers.entry(g).or_insert_with(|| Newcomers {
            who: HashSet::new(),
            new: BTreeSet::new(),
            at: Instant::now() + CARDS_WAIT,
        });
        if changed {
            newcomers.who.insert(from);
        }
        if new && !alone {
            newcomers.new.insert(from);
        }
        for cards in in_parts(cards) {
            self.send_direct(from, DirectContent::Cards { group: g, cards }, None);
        }
    }

    /// All those of a group whose name we know.
    fn cards_of(&self, g: &GroupId) -> Vec<Card> {
        let people = self.st.groups.get(g).into_iter().flat_map(|gr| &gr.people);
        let named = people.filter(|(_, who)| !who.name.is_empty());
        named.map(|(p, who)| self.card(p, &who.name)).collect()
    }

    /// Name to the large groups we run those who came in, where it is time
    /// at `now` (or in all, without one).
    pub(super) fn name_newcomers(&mut self, now: Option<Instant>) {
        let due = |_: &GroupId, n: &mut Newcomers| now.is_none_or(|now| n.at <= now);
        let due: Vec<_> = self.newcomers.extract_if(due).collect();
        let me = self.me();
        for (g, Newcomers { who, new, .. }) in due {
            let Some(gr) = self.st.groups.get(&g) else {
                continue;
            };
            let named = |p: &IdentityKey| Some(self.card(p, &gr.people.get(p)?.name));
            let cards = who.iter().filter_map(named).collect();
            let others = gr.state.members.iter().filter(|m| **m != me);
            let (new, known) = others.copied().partition(|m| new.contains(m));
            let all = self.cards_of(&g);
            for (to, cards) in [(known, cards), (new, all)] {
                let to: Vec<_> = to;
                for cards in in_parts(cards).into_iter().filter(|_| !to.is_empty()) {
                    self.group_tell_to(g, to.clone(), GroupContent::Cards(cards));
                }
            }
        }
    }

    /// `from`, who runs a group, names some of its members. What these say
    /// of themselves counts more.
    pub(super) fn cards(&mut self, from: IdentityKey, g: GroupId, cards: Vec<Card>) {
        let me = self.me();
        let Some(gr) = self.st.groups.get_mut(&g) else {
            return;
        };
        if gr.state.rank(&from).is_none() {
            return;
        }
        let members: HashSet<_> = gr.state.members.iter().copied().collect();
        let mut bots = Vec::new();
        let mut changed = false;
        for c in cards {
            if c.id == me || !members.contains(&c.id) || !gr.hearsay(&c.id) && c.id != from {
                continue;
            }
            let name = clean_name(&c.name);
            if name.is_empty() {
                continue;
            }
            changed |= gr.named(c.id, name);
            bots.extend(c.commands.map(|commands| (c.id, commands)));
        }
        for (bot, commands) in bots {
            self.is_bot(bot, commands);
        }
        if changed {
            self.dirty = true;
            self.emit_group(&g);
        }
    }
}
