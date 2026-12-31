//! What others may make us keep or do. Whoever knows our ID can write to us,
//! with as many identities as they like: a stranger, a contact or a member of
//! a group must not make the profile grow without end, drown what others say,
//! or stop the app.

use super::*;
use hearth_proto::Pass;

/// People we know nothing of but their devices and keys: they may turn out to
/// be members of a group whose invitation is on its way. Past this many, the
/// first ones are forgotten.
pub(super) const STRANGERS_MAX: usize = 500;
/// Keys that a device may give us for groups we are not in.
pub(super) const KEYS_TO_COME: usize = 32;
/// Messages, and changes to them, that one person may send in a conversation
/// in a row, and per minute after that. By the clock of the relay, for those
/// that waited while we were away are not one burst, but only between the
/// time we left and now, by ours: the relay cannot make more of it.
pub(super) const TALK_BURST: f64 = 300.0;
/// What we send in a row ourselves: a little less, for the clocks and the
/// networks between us.
pub(super) const OUR_BURST: f64 = 250.0;
const TALK_PER_MINUTE: f64 = 30.0;
/// What a message of a bot costs in a group, where it answers everyone. An
/// administrator let it in, and can put it out.
const COST_OF_BOT: f64 = 0.25;
/// A call takes as much as so many messages.
pub(super) const CALL_COST: f64 = 10.0;

/// How much of what they may send each person used up, and when they last did.
#[derive(Default)]
pub(super) struct Floods(HashMap<(ConvId, IdentityKey), (f64, u64)>);

fn refilled((used, at): (f64, u64), now: u64) -> f64 {
    let minutes = now.saturating_sub(at) as f64 / 60_000.0;
    (used - minutes * TALK_PER_MINUTE).max(0.0)
}

impl Floods {
    /// Whether `from` may send something that costs `cost` in `conv`, at `ts`,
    /// with at most `burst` in a row.
    fn take(
        &mut self,
        (conv, from): (ConvId, IdentityKey),
        cost: f64,
        burst: f64,
        ts: u64,
    ) -> bool {
        let last = self.0.entry((conv, from)).or_insert((0.0, ts));
        let used = refilled(*last, ts) + cost;
        if used > burst {
            return false;
        }
        *last = (used, ts.max(last.1));
        true
    }

    /// Forget those who used nothing up.
    pub(super) fn forget(&mut self, now: u64) {
        self.0.retain(|_, last| refilled(*last, now) > 0.0);
    }
}

impl Engine {
    /// Do what a message asks for. One that makes us panic is lost: it must
    /// not come back each time the app starts.
    pub(super) fn survive(&mut self, what: impl FnOnce(&mut Self)) {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| what(self)));
        if done.is_err() {
            // logged by the panic hook
            tracing::error!("a message could not be handled");
            self.mirroring = false;
            self.retrying = None;
            self.notice(About::Broken, |_| {
                text!(
                    "A message could not be read: it made the app fail. The app goes on without it."
                )
            });
        }
    }

    /// Whether we take something from `from`, which costs `cost`. Our other
    /// devices hold themselves to it.
    pub(super) fn takes(&mut self, conv: ConvId, from: IdentityKey, cost: f64, ts: u64) -> bool {
        let ts = ts.max(self.backlog_from).min(now_millis());
        let cost = cost * self.cost_of(&conv, &from);
        let takes = from == self.me() || self.floods.take((conv, from), cost, TALK_BURST, ts);
        if !takes {
            self.flooded(conv, from);
        }
        takes
    }

    /// Whether we may send something ourselves: those who get it would drop
    /// what is too much. If not, the user knows.
    pub(super) fn may_send(&mut self, conv: ConvId, cost: f64) -> bool {
        let us = (conv, self.me());
        let cost = cost * self.cost_of(&conv, &us.1);
        let may = self.floods.take(us, cost, OUR_BURST, now_millis());
        if !may {
            self.error(text!("Not sent: you send too much at once. Wait a minute."));
        }
        may
    }

    fn cost_of(&self, conv: &ConvId, who: &IdentityKey) -> f64 {
        let group = match conv {
            ConvId::Group(g) => self.st.groups.get(g),
            ConvId::Direct(_) => None,
        };
        match group.is_some_and(|gr| gr.state.bot(who).is_some()) {
            true => COST_OF_BOT,
            false => 1.0,
        }
    }

    /// Whether `person` is more to us than someone who wrote once.
    fn kept(&self, person: &IdentityKey) -> bool {
        let st = &self.st;
        let waits = |d: &IdentityKey| st.pending_plain.contains_key(d);
        *person == self.me()
            || st.contacts.contains_key(person)
            || st.blocked.contains_key(person)
            || st.joining.values().any(|a| a.contains(person))
            || st.groups.values().any(|g| g.state.members.contains(person))
            || waits(person)
            || self.devices_of(person).iter().any(waits)
    }

    /// `person` wrote for the first time.
    pub(super) fn met(&mut self, person: IdentityKey) {
        if self.kept(&person) {
            return;
        }
        self.st.strangers.push_back(person);
        while self.st.strangers.len() > STRANGERS_MAX {
            let Some(old) = self.st.strangers.pop_front() else {
                return;
            };
            if !self.kept(&old) {
                self.forget_person(&old);
            }
        }
    }

    /// Who counted, as a contact or as a member of a group, and no longer
    /// does, is a stranger again: forgotten in turn.
    pub(super) fn part_from_the_gone(&mut self) {
        let listed: HashSet<_> = self.st.strangers.iter().copied().collect();
        let people = self.st.people.keys().copied();
        let others: Vec<_> = people.filter(|p| !listed.contains(p)).collect();
        for p in others {
            self.met(p);
        }
    }

    fn forget_person(&mut self, person: &IdentityKey) {
        let devices = self.devices_of(person).to_vec();
        self.devices_left(person, &devices);
        for d in &devices {
            self.st.group_keys.remove_sender(d);
        }
        self.st.people.remove(person);
        self.dirty = true;
    }

    /// Whether we keep a key that `device` gives us for `group`.
    pub(super) fn takes_key(&self, device: &IdentityKey, group: &GroupId) -> bool {
        let keys = &self.st.group_keys;
        let ours = |g: &GroupId| self.st.group_of_key(g).is_some();
        ours(group)
            || keys.has(group, device)
            || keys.groups_of(device).filter(|g| !ours(g)).count() < KEYS_TO_COME
    }

    // ------------------------------------------------------------- passes

    /// Whether `person` is no stranger to us: they get our pass.
    pub(super) fn welcome(&self, person: &IdentityKey) -> bool {
        let there = |g: &Group| g.accepted && g.state.members.contains(person);
        *person == self.me()
            || !self.st.blocked.contains_key(person)
                && (self.st.trusts(person) || self.st.groups.values().any(there))
    }

    /// Our pass for `device`, until it has it, if it may. A message that
    /// `may_be_lost` does not count.
    pub(super) fn pass_for(&mut self, device: &IdentityKey, may_be_lost: bool) -> Option<Pass> {
        let told = self.st.pass_told.contains(device);
        // as for the claim: it may have missed those before
        if told && self.st.sessions.handshake(device).is_none() {
            return None;
        }
        let person = self.owner(device)?;
        if !self.welcome(&person) {
            return None;
        }
        if !may_be_lost {
            self.st.pass_told.insert(*device);
        }
        Some(self.st.pass)
    }

    /// Draw another pass: those we want nothing from any more keep one that
    /// is worth nothing.
    pub(super) fn new_pass(&mut self) {
        self.st.pass = random();
        self.st.pass_told.clear();
        self.publish_bundle();
        let people = self.known_people();
        let theirs = people.iter().flat_map(|p| self.devices_of(p).to_vec());
        let all: BTreeSet<_> = theirs.chain(self.other_devices()).collect();
        for d in all {
            self.send_to_device(d, DirectContent::Devices, None);
        }
    }

    /// `device`, as the relay is to know that we write to it: what `wakes`
    /// others leaves our own devices alone.
    pub(super) fn recipient(&self, device: IdentityKey, wakes: bool) -> hearth_proto::Recipient {
        hearth_proto::Recipient {
            who: device,
            pass: self.st.passes.get(&device).copied(),
            wake: wakes && !self.st.own_devices.keys().any(|d| d == device),
            tag: Tag::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::super::devices::tests::carry;
    use super::*;

    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 60 * MINUTE;

    fn person(n: u32) -> IdentityKey {
        sha256(&[&n.to_be_bytes()])
    }

    impl Bench {
        fn says(&mut self, from: IdentityKey, ts: u64) {
            let text = Message::text(random(), ts, "hello".into());
            self.e.direct(from, ts, DirectContent::Message(text));
        }

        fn kept_of(&self, conv: ConvId) -> usize {
            self.e.st.history.get(&conv).map_or(0, |h| h.len())
        }

        fn befriends_id(&mut self, id: IdentityKey) {
            let name = "Friend".into();
            self.e.command(Command::AddContact { id, name });
        }

        fn invited(&mut self, by: IdentityKey) -> GroupId {
            let members = vec![by, self.e.me()];
            let state = GroupState::new("team".into(), by, members);
            let id = state.id;
            self.e.direct(by, 0, DirectContent::GroupState(state));
            id
        }
    }

    #[tokio::test]
    async fn nobody_floods_a_conversation() {
        let mut b = Bench::new("flood");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        let now = now_millis() - HOUR;
        for _ in 0..TALK_BURST as usize + 5 {
            b.says(*PEER, now);
        }
        assert_eq!(b.kept_of(*DIRECT), TALK_BURST as usize);
        // what waited while we were away came over time
        b.says(*PEER, now + MINUTE);
        assert_eq!(b.kept_of(*DIRECT), TALK_BURST as usize + 1);
        b.says(*DIRECT_OTHER, now);
        assert_eq!(b.kept_of(ConvId::Direct(*DIRECT_OTHER)), 1);
        b.e.floods.forget(now + MINUTE);
        assert_eq!(b.e.floods.0.len(), 1, "who sent little is forgotten");
        b.e.floods.forget(now + 20 * MINUTE);
        assert!(b.e.floods.0.is_empty());
    }

    #[tokio::test]
    async fn the_relay_makes_no_more_time_than_there_was() {
        let mut b = Bench::new("flood-clock");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        let now = now_millis();
        let takes = |b: &mut Bench, since: u64, times: Vec<u64>| {
            b.e.backlog_from = since;
            b.e.floods = Floods::default();
            let before = b.kept_of(*DIRECT);
            for ts in times {
                b.says(*PEER, ts);
            }
            b.kept_of(*DIRECT) - before
        };
        let burst = TALK_BURST as usize;
        let more = |from: u64| (0..TALK_BURST as u64 + 5).map(move |i| from + i * MINUTE);
        assert_eq!(takes(&mut b, 0, more(now).collect()), burst, "no future");
        // we were there all along: no past either
        assert_eq!(takes(&mut b, now, more(now - 6 * HOUR).collect()), burst);
        // we left six hours ago
        let since = now - 6 * HOUR;
        assert_eq!(takes(&mut b, since, more(since).collect()), burst + 5);
    }

    #[tokio::test]
    async fn who_counts_no_more_is_a_stranger_again() {
        let mut b = Bench::new("gone-people");
        let [friend, member, nobody] = [1, 2, 3].map(person);
        for p in [friend, member, nobody] {
            b.knows(p);
        }
        b.befriends_id(friend);
        let g = b.invited(member);
        b.e.maintenance(now_millis());
        assert_eq!(b.e.st.strangers, [nobody]);
        b.e.maintenance(now_millis());
        assert_eq!(b.e.st.strangers, [nobody], "once");
        b.e.command(Command::RemoveContact(friend));
        b.e.command(Command::LeaveGroup(g));
        b.e.maintenance(now_millis());
        assert_eq!(b.e.st.strangers.len(), 2, "they are still to be told");
        b.e.st.pending_plain.clear();
        b.e.maintenance(now_millis());
        let gone: BTreeSet<_> = b.e.st.strangers.iter().copied().collect();
        assert_eq!(gone, [friend, member, nobody].into());
        // and forgotten in turn
        for n in 10..10 + STRANGERS_MAX as u32 {
            b.knows(person(n));
        }
        b.e.maintenance(now_millis());
        assert_eq!(b.e.st.people.len(), STRANGERS_MAX);
    }

    static DIRECT_OTHER: std::sync::LazyLock<IdentityKey> = std::sync::LazyLock::new(random);

    #[tokio::test]
    async fn a_reaction_counts_as_much_as_a_message() {
        let mut b = Bench::new("flood-changes");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        let text = Message::text([1; 16], 0, "hello".into());
        b.e.direct(*PEER, 0, DirectContent::Message(text));
        for i in 0..TALK_BURST as usize + 5 {
            let emoji = "👍".into();
            let (id, on) = ([1; 16], i % 2 == 0);
            let change = Change::React { emoji, on };
            b.e.direct(*PEER, 0, DirectContent::Change { id, change });
        }
        // the last one taken put it back
        assert_eq!(b.e.st.history[&*DIRECT][0].reactions.len(), 1);
    }

    #[tokio::test]
    async fn little_is_kept_of_a_request() {
        let mut b = Bench::new("request-flood");
        b.knows(*PEER);
        let now = now_millis();
        for i in 0..150 {
            b.says(*PEER, now + i);
        }
        assert_eq!(b.kept_of(*DIRECT), HISTORY_OF_REQUEST);
        b.e.command(Command::Accept(*DIRECT));
        b.says(*PEER, now);
        assert_eq!(b.kept_of(*DIRECT), HISTORY_OF_REQUEST + 1);
    }

    #[tokio::test]
    async fn strangers_are_forgotten_but_not_who_counts() {
        let mut b = Bench::new("strangers");
        let meets = |b: &mut Bench, n: u32| {
            b.knows(person(n));
            b.e.met(person(n));
        };
        meets(&mut b, 0);
        meets(&mut b, 1);
        // the first one wrote since
        b.says(person(0), 0);
        let key = OwnSenderKey::generate().distribution([7; 16], &b.e.me());
        b.e.sender_key(person(1), &key);
        for n in 2..=STRANGERS_MAX as u32 {
            meets(&mut b, n);
        }
        assert!(b.e.st.people.contains_key(&person(1)), "the last to fit");
        meets(&mut b, 1000);
        meets(&mut b, 1001);
        let st = &b.e.st;
        assert!(st.people.contains_key(&person(0)), "a request");
        assert!(!st.people.contains_key(&person(1)));
        assert!(!st.group_keys.has(&[7; 16], &person(1)));
        assert!(st.strangers.len() <= STRANGERS_MAX);
        let before = st.strangers.len();
        // someone we know is none
        meets(&mut b, 0);
        assert_eq!(b.e.st.strangers.len(), before);
    }

    #[tokio::test]
    async fn who_is_more_than_a_stranger_is_kept_and_who_we_know_is_welcome() {
        let mut b = Bench::new("kept");
        let me = b.e.me();
        let is = |b: &Bench, n: u32| (b.e.kept(&person(n)), b.e.welcome(&person(n)));
        assert_eq!((b.e.kept(&me), b.e.welcome(&me)), (true, true));
        assert_eq!(is(&b, 1), (false, false), "nobody");

        b.e.ensure_contact(person(2), false);
        assert_eq!(is(&b, 2), (true, false), "a request");
        b.e.ensure_contact(person(3), true);
        assert_eq!(is(&b, 3), (true, true), "a contact");
        b.e.st.blocked.insert(person(3), String::new());
        b.e.st.blocked.insert(person(4), String::new());
        assert_eq!(is(&b, 3), (true, false), "a contact who is blocked");
        assert_eq!(is(&b, 4), (true, false), "blocked");

        b.e.st.joining.insert([1; 16], [person(5)].into());
        assert_eq!(is(&b, 5), (true, false), "whose group we ask to join");

        let team = |accepted, n| {
            let state = GroupState::new("team".into(), person(n), vec![person(n), me]);
            (state.id, Group::new(state, person(n), accepted))
        };
        b.e.st.groups.extend([team(true, 6), team(false, 7)]);
        assert_eq!(is(&b, 6), (true, true), "a member of our group");
        assert_eq!(is(&b, 7), (true, false), "of one we are not in yet");

        let waits = std::collections::VecDeque::new();
        b.e.st.pending_plain.insert(person(8), waits.clone());
        assert_eq!(is(&b, 8), (true, false), "something waits for them");
        b.has_devices(person(9), 1, &[person(90)]);
        assert_eq!(is(&b, 9), (false, false));
        b.e.st.pending_plain.insert(person(90), waits);
        assert_eq!(is(&b, 9), (true, false), "or for one of their devices");
    }

    #[tokio::test]
    async fn our_pass_goes_once_to_a_device_unless_it_may_be_lost() {
        let mut b = Bench::new("pass-once");
        b.knows(*PEER);
        let device = b.e.devices_of(&PEER)[0];
        assert_eq!(b.e.pass_for(&device, false), None, "a stranger");
        b.befriends_id(*PEER);
        b.e.st.pass_told.clear();
        let ours = Some(b.e.st.pass);
        assert_eq!(b.e.pass_for(&device, true), ours);
        assert_eq!(b.e.pass_for(&device, false), ours);
        assert_eq!(b.e.pass_for(&device, false), None, "it has it");
        assert_eq!(b.e.pass_for(&person(1), false), None, "whose is it?");
    }

    #[tokio::test]
    async fn a_device_gives_few_keys_for_groups_we_are_not_in() {
        let mut b = Bench::new("keys");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        let ours = b.invited(*PEER);
        let me = b.e.me();
        let mut gives = |g| {
            let key = OwnSenderKey::generate().distribution(g, &me);
            b.e.sender_key(*PEER, &key);
            b.e.st.group_keys.has(&g, &PEER)
        };
        for n in 0..KEYS_TO_COME as u8 {
            assert!(gives([n; 16]));
        }
        assert!(!gives([100; 16]));
        assert!(gives([0; 16]), "a newer one");
        assert!(gives(ours));
    }

    #[tokio::test]
    async fn a_contact_adds_us_to_so_many_groups_at_once() {
        let mut b = Bench::new("groups");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        b.knows(person(1));
        b.befriends_id(person(1));
        b.invited(person(1));
        // those of others do not count
        let other = b.invited(random());
        b.e.command(Command::Accept(ConvId::Group(other)));
        assert!(b.e.st.groups[&other].accepted);
        for _ in 0..GROUPS_OF_CONTACT {
            let g = b.invited(*PEER);
            assert!(b.e.st.groups[&g].accepted);
        }
        let g = b.invited(*PEER);
        assert!(!b.e.st.groups[&g].accepted, "one too many");
        for _ in 0..REQUESTS_MAX + 5 {
            b.invited(*PEER);
        }
        let asks = b.e.st.groups.values().filter(|g| !g.accepted);
        assert_eq!(asks.count(), REQUESTS_MAX);
    }

    #[tokio::test]
    async fn a_contact_rings_once_at_a_time_and_not_without_end() {
        let mut b = Bench::new("rings");
        b.knows(*PEER);
        b.befriends_id(*PEER);
        let now = now_millis();
        for _ in 0..100 {
            let call = random();
            b.e.direct(*PEER, now, DirectContent::CallInvite { call });
            assert_eq!(b.e.ringing.len(), 1);
        }
        let logged = (TALK_BURST / CALL_COST) as usize - 1;
        assert_eq!(b.kept_of(*DIRECT), logged, "missed calls");
    }

    #[tokio::test]
    async fn a_message_that_makes_us_panic_does_not_stop_us() {
        let mut b = Bench::new("poison");
        b.e.mirroring = true;
        b.e.survive(|_| panic!("on purpose"));
        assert!(!b.e.mirroring);
        b.says(*PEER, 0);
        assert_eq!(b.kept_of(*DIRECT), 1);
    }

    #[tokio::test]
    async fn contacts_get_our_pass_and_who_is_blocked_does_not() {
        let mut all = ["pass-alice", "pass-bob", "pass-eve"].map(Bench::new);
        let ids: Vec<_> = all.iter().map(|b| b.e.me()).collect();
        for i in 0..3 {
            for j in 0..3 {
                if i != j {
                    let [a, b] = all.get_disjoint_mut([i, j]).unwrap();
                    a.gets_devices_of(b);
                    a.gets_keys_of(b);
                }
            }
        }
        let [alice, bob, eve] = &mut all;
        let (a, b, e) = (ids[0], ids[1], ids[2]);
        let pass_at = |who: &Bench, of: &Bench| who.e.recipient(of.device(), false).pass;
        // Bob writes to Alice, who has not accepted him
        bob.writes(ConvId::Direct(a), "hello");
        eve.writes(ConvId::Direct(a), "hello");
        carry(&mut [alice, bob, eve]).await;
        assert_eq!(pass_at(alice, bob), Some(bob.e.st.pass));
        assert_eq!(pass_at(bob, alice), None, "a stranger so far");
        for p in [b, e] {
            alice.e.command(Command::Accept(ConvId::Direct(p)));
            alice.writes(ConvId::Direct(p), "hi");
        }
        carry(&mut [alice, bob, eve]).await;
        let old = alice.e.st.pass;
        assert_eq!(pass_at(bob, alice), Some(old));
        assert_eq!(pass_at(eve, alice), Some(old));
        while alice.out.try_recv().is_ok() {}
        alice.e.command(Command::Block(e));
        alice.saved();
        let new = alice.e.st.pass;
        assert_ne!(new, old);
        let published = std::iter::from_fn(|| alice.out.try_recv().ok());
        let mut published = published.filter_map(|m| match m {
            ClientMsg::PublishBundle { pass, .. } => Some(pass),
            _ => None,
        });
        assert_eq!(published.next(), Some(new));
        carry(&mut [alice, bob, eve]).await;
        assert_eq!(pass_at(bob, alice), Some(new));
        assert_eq!(pass_at(eve, alice), Some(old));
        // the relay is told with each message
        bob.writes(ConvId::Direct(a), "again");
        let sent = bob.relay_asked().await;
        let shown = sent.iter().find_map(|m| match m {
            ClientMsg::Send { to, .. } => Some(to[0].pass),
            _ => None,
        });
        assert_eq!(shown, Some(Some(new)));
    }
}
