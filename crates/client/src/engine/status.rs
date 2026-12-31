//! Whether people are online, and what they say of themselves.
//!
//! What someone says ([`Status`]) goes with their name: to their contacts and
//! the members of their groups, who keep it until it is over.
//!
//! Who is online is only told by those who choose to ([`Sharing`]). Each
//! device gives each device it tells a key of their own, once, as a message.
//! A [`Beat`] sealed with it follows every few minutes, as a signal, which
//! the relay hands over or drops: it would be of no use later, and as a
//! message it would move the session on, and be saved, each time.

use super::*;

/// How long someone is shown after their last word. A clock further than
/// that from ours says nothing we take.
const LASTS: Duration = Duration::from_secs(600);
/// How often we say that we are still there: one word may be lost.
const AGAIN: Duration = Duration::from_secs(240);
/// How long those shown before we lost the relay have to say so again.
const CHECKED: Duration = Duration::from_secs(30);
/// Devices told in one go, and during a call, which goes first: a slow link
/// would not carry more.
const AT_ONCE: usize = 4;
const AT_ONCE_IN_CALL: usize = 1;
/// A key serves that long: a week.
const KEY_LASTS_MS: u64 = 604_800_000;
/// Keys kept from devices of people we do not know, who may still turn out
/// to be friends.
const KEYS_OF_STRANGERS: usize = 1024;

/// Bytes of a [`Word`], at most.
const WORD: usize = 48;

/// What a device of someone last said.
struct Heard {
    beat: Beat,
    until: Instant,
}

/// What we tell a device.
struct Told {
    presence: Presence,
    ask: bool,
    /// The time in our last word, which the next one has to come after.
    said: u64,
    /// When the next one is due.
    again: Instant,
}

#[derive(Default)]
pub(super) struct Statuses {
    heard: HashMap<IdentityKey, Heard>,
    told: HashMap<IdentityKey, Told>,
    /// The devices to tell now.
    due: BTreeSet<IdentityKey>,
}

impl Statuses {
    /// Whether some are to be told something.
    pub(super) fn has_due(&self) -> bool {
        !self.due.is_empty()
    }
}

/// A status as it is shown, unless it is empty or over.
pub(super) fn clean_status(s: Option<Status>, now: u64) -> Option<Status> {
    let s = s?;
    let text = clean(&s.text, MAX_STATUS, false);
    let over = s.until.is_some_and(|at| at <= now);
    (!text.is_empty() && !over).then_some(Status { text, ..s })
}

/// What a word is sealed as: always as long, so that the relay cannot tell
/// one from another.
pub(super) fn sealable(word: &Word) -> Vec<u8> {
    let mut plain = encode(word).unwrap_or_default();
    plain.resize(WORD, 0);
    plain
}

/// Whether a key given at `at` still serves.
fn serves(at: u64, now: u64) -> bool {
    now.saturating_sub(at) < KEY_LASTS_MS
}

impl Engine {
    // ------------------------------------------------ what people say

    pub(super) fn say_status(&mut self, status: Option<Status>) {
        let status = clean_status(status, now_millis());
        if status == self.st.status {
            return;
        }
        self.st.status = status.clone();
        self.dirty = true;
        for p in self.close_people() {
            self.send_direct(p, DirectContent::Status(status.clone()), None);
        }
        let groups = self.st.groups.iter();
        let large = groups.filter(|(g, gr)| gr.accepted && gr.state.is_large() && self.heard_in(g));
        for g in large.map(|(g, _)| *g).collect::<Vec<_>>() {
            self.group_tell(g, GroupContent::Status(status.clone()));
        }
        self.emit(Event::Status(status));
    }

    pub(super) fn peer_status(&mut self, from: IdentityKey, status: Option<Status>) {
        let status = clean_status(status, now_millis());
        if let Some(c) = self.st.contacts.get_mut(&from) {
            c.status = status.clone();
            self.emit_contact(&from);
        }
        let mut there = Vec::new();
        for (g, gr) in &mut self.st.groups {
            if let Some(p) = gr.people.get_mut(&from) {
                p.status = status.clone();
                there.push(*g);
            }
        }
        for g in there {
            self.emit_group(&g);
        }
        self.dirty = true;
    }

    /// Forget those whose time has come. Everyone does: nobody is told.
    pub(super) fn expire_statuses(&mut self, now: u64) {
        let over = |s: &mut Option<Status>| {
            let over = |s: &mut Status| s.until.is_some_and(|at| at <= now);
            s.take_if(over).is_some()
        };
        if over(&mut self.st.status) {
            self.dirty = true;
            self.emit(Event::Status(None));
        }
        let contacts = self.st.contacts.iter_mut();
        let contacts = contacts.filter_map(|(id, c)| over(&mut c.status).then_some(*id));
        for id in contacts.collect::<Vec<_>>() {
            self.dirty = true;
            self.emit_contact(&id);
        }
        let groups = self.st.groups.iter_mut().filter_map(|(g, gr)| {
            let people = gr.people.values_mut();
            let over = people.filter_map(|p| over(&mut p.status).then_some(()));
            (over.count() > 0).then_some(*g)
        });
        for g in groups.collect::<Vec<_>>() {
            self.dirty = true;
            self.emit_group(&g);
        }
    }

    // --------------------------------------------- telling we are online

    pub(super) fn set_sharing(&mut self, sharing: Sharing) {
        if sharing != self.st.sharing {
            self.st.sharing = sharing;
            self.dirty = true;
            if sharing.with == Audience::Nobody {
                let people = self.people_heard();
                self.statuses.heard.clear();
                for p in people {
                    self.emit_presence(&p);
                }
            }
            self.share_presence();
        }
        self.emit(Event::Sharing(sharing));
    }

    fn presence(&self) -> Presence {
        match self.st.sharing {
            Sharing {
                with: Audience::Nobody,
                ..
            }
            | Sharing {
                invisible: true, ..
            } => Presence::Offline,
            _ if self.st.alerts.do_not_disturb => Presence::Busy,
            _ => Presence::Online,
        }
    }

    /// Those we let see whether we are online.
    fn audience(&self) -> BTreeSet<IdentityKey> {
        let mut people = match self.st.sharing.with {
            Audience::Nobody => BTreeSet::new(),
            Audience::Contacts => {
                let contacts = self.st.contacts.iter().filter(|(_, c)| c.accepted);
                contacts.map(|(p, _)| *p).collect()
            }
            Audience::Groups => self.close_people(),
        };
        people.retain(|p| *p != self.me() && !self.st.blocked.contains_key(p));
        people
    }

    /// See who is to be told what: all of them now and then, some at once
    /// when something changed.
    pub(super) fn share_presence(&mut self) {
        let mine = self.presence();
        let mut to = BTreeSet::new();
        if mine != Presence::Offline {
            for p in self.audience() {
                to.extend(self.devices_of(&p));
            }
        }
        let now = Instant::now();
        let Statuses { told, due, .. } = &mut self.statuses;
        told.retain(|d, t| {
            if to.contains(d) {
                return true;
            }
            // those we no longer tell hear it, then no more
            if t.presence != Presence::Offline {
                (t.presence, t.ask) = (Presence::Offline, false);
                due.insert(*d);
            }
            due.contains(d)
        });
        for d in to {
            let t = told.entry(d).or_insert(Told {
                presence: Presence::Offline,
                ask: false,
                said: 0,
                again: now,
            });
            if t.presence != mine || t.again <= now {
                t.ask |= t.presence == Presence::Offline;
                t.presence = mine;
                due.insert(d);
            }
        }
    }

    /// The relay is back: say so, and ask who is there.
    pub(super) fn share_presence_again(&mut self) {
        let now = Instant::now();
        for t in self.statuses.told.values_mut() {
            (t.ask, t.again) = (true, now);
        }
        self.share_presence();
        if self.presence() != Presence::Offline {
            // who left meanwhile will not answer
            for h in self.statuses.heard.values_mut() {
                h.until = h.until.min(now + CHECKED);
            }
        }
    }

    /// Tell some of those who are to be.
    pub(super) fn tell_some(&mut self) {
        if !self.connected || !self.anon_connected {
            return;
        }
        let some = match self.call {
            Some(_) => AT_ONCE_IN_CALL,
            None => AT_ONCE,
        };
        for _ in 0..some {
            let Some(d) = self.statuses.due.pop_first() else {
                return;
            };
            self.tell_device(d);
        }
    }

    fn tell_device(&mut self, d: IdentityKey) {
        let Some(t) = self.statuses.told.get_mut(&d) else {
            return;
        };
        let now = now_millis();
        t.said = now.max(t.said + 1);
        t.again = Instant::now() + AGAIN;
        let beat = Beat {
            at: t.said,
            presence: t.presence,
            ask: std::mem::take(&mut t.ask),
        };
        let given = self.st.status_given.get(&d);
        let leaving = beat.presence == Presence::Offline;
        let given = given.filter(|(_, at)| leaving || serves(*at, now));
        if let Some((seal, _)) = given {
            let payload = seal.seal(&sealable(&Word::Beat(beat)));
            self.anon.send(ClientMsg::Signal {
                to: vec![self.recipient(d, false)],
                payload,
            });
        } else if !leaving {
            let key = random();
            let seal = SharedSeal::status(&key);
            self.st.status_given.insert(d, (seal, now));
            self.send_to_device(d, DirectContent::Presence { key, beat }, None);
        }
    }

    /// Say `word` to `d`, or give it the key of what we say first: it would
    /// not know what to do with the word before. Whether it was said.
    pub(super) fn say(&mut self, d: IdentityKey, word: &Word) -> bool {
        let now = now_millis();
        let given = self.st.status_given.get(&d);
        if let Some((seal, _)) = given.filter(|(_, at)| serves(*at, now)) {
            let payload = seal.seal(&sealable(word));
            self.anon.send(ClientMsg::Signal {
                to: vec![self.recipient(d, false)],
                payload,
            });
            return true;
        } else if self.statuses.told.contains_key(&d) {
            self.tell_device(d);
        } else {
            let key = random();
            let beat = Beat {
                at: now,
                presence: Presence::Offline,
                ask: false,
            };
            self.st
                .status_given
                .insert(d, (SharedSeal::status(&key), now));
            self.send_to_device(d, DirectContent::Presence { key, beat }, None);
        }
        false
    }

    /// The app stops: tell everyone at once.
    pub(super) fn go_offline(&mut self) {
        for t in self.statuses.told.values_mut() {
            t.presence = Presence::Offline;
        }
        if self.connected && self.anon_connected {
            for d in self.statuses.told.keys().copied().collect::<Vec<_>>() {
                self.tell_device(d);
            }
        }
    }

    // ---------------------------------------------- who else is online

    /// Whether we take word from `id` of being online.
    fn sees(&self, id: &IdentityKey) -> bool {
        let shares = |g: &Group| g.accepted && g.state.members.contains(id);
        self.st.sharing.with != Audience::Nobody
            && !self.st.blocked.contains_key(id)
            && (self.st.trusts(id) || self.st.groups.values().any(shares))
    }

    /// The most available of their devices speaks for them.
    fn presence_of(&self, id: &IdentityKey) -> Presence {
        let heard = |d| self.statuses.heard.get(d).map(|h| h.beat.presence);
        let all = self.devices_of(id).iter().filter_map(heard);
        all.max().unwrap_or_default()
    }

    /// Those who said something of being online.
    pub(super) fn people_heard(&self) -> BTreeSet<IdentityKey> {
        let devices = self.statuses.heard.keys();
        devices.filter_map(|d| self.owner(d)).collect()
    }

    pub(super) fn emit_presence(&self, id: &IdentityKey) {
        let (id, presence) = (*id, self.presence_of(id));
        self.emit(Event::Presence { id, presence });
    }

    /// `device`, of `from`, gives us the key of what it will say.
    pub(super) fn presence_key(
        &mut self,
        from: IdentityKey,
        device: IdentityKey,
        key: &[u8; 32],
        beat: Beat,
    ) {
        if from == self.me() || self.st.blocked.contains_key(&from) {
            return;
        }
        // we may accept them later, and they give it once
        let known = self.known_people().contains(&from);
        let keys = &mut self.st.status_keys;
        if !known && !keys.contains_key(&device) && keys.len() >= KEYS_OF_STRANGERS {
            return;
        }
        keys.insert(device, SharedSeal::status(key));
        self.dirty = true;
        self.beat(from, device, beat);
    }

    /// A signal from the relay, which does not say whose it is.
    pub(super) fn signaled(&mut self, payload: &[u8]) {
        let mut keys = self.st.status_keys.iter();
        let Some((device, seal)) = keys.find(|(_, seal)| seal.matches(payload)) else {
            return;
        };
        let device = *device;
        if let Ok(plain) = seal.open(payload)
            && let Ok((word, _)) = postcard::take_from_bytes(&plain)
            && let Some(from) = self.owner(&device)
        {
            match word {
                Word::Beat(beat) => self.beat(from, device, beat),
                Word::Typing { at, place } => self.peer_types(from, device, at, place),
            }
        }
    }

    fn beat(&mut self, from: IdentityKey, device: IdentityKey, beat: Beat) {
        let last = self.statuses.heard.get(&device).map_or(0, |h| h.beat.at);
        // the relay may hold back what it carries, or send it again
        let fresh = beat.at.abs_diff(now_millis()) < LASTS.as_millis() as u64;
        if !self.sees(&from) || !fresh || beat.at <= last {
            return;
        }
        let before = self.presence_of(&from);
        let until = Instant::now() + LASTS;
        self.statuses.heard.insert(device, Heard { beat, until });
        if self.presence_of(&from) != before {
            self.emit_presence(&from);
        }
        if beat.ask && self.statuses.told.contains_key(&device) {
            self.statuses.due.insert(device);
        }
    }

    /// Those who have not said for too long that they are there no longer are.
    pub(super) fn expire_presences(&mut self, now: Instant) {
        let heard = self.statuses.heard.iter();
        let over = heard.filter(|(_, h)| h.until <= now).map(|(d, _)| *d);
        self.forget_heard(&over.collect::<Vec<_>>());
    }

    /// Nothing more is known of these devices.
    fn forget_heard(&mut self, devices: &[IdentityKey]) {
        for d in devices {
            let owner = self.owner(d);
            let heard = self.statuses.heard.remove(d);
            let shown = heard.is_some_and(|h| h.beat.presence != Presence::Offline);
            if let Some(p) = owner.filter(|_| shown) {
                self.emit_presence(&p);
            }
        }
    }

    /// `id` is blocked: they are not shown online, nor do they see us.
    pub(super) fn forget_presence(&mut self, id: &IdentityKey) {
        let devices = self.devices_of(id).to_vec();
        self.forget_heard(&devices);
        self.share_presence();
    }

    /// `gone` are no longer devices of `person`.
    pub(super) fn presence_left(&mut self, person: &IdentityKey, gone: &[IdentityKey]) {
        let mut shown = false;
        for d in gone {
            self.st.status_given.remove(d);
            self.st.status_keys.remove(d);
            shown |= self.statuses.heard.remove(d).is_some();
            self.statuses.told.remove(d);
            self.statuses.due.remove(d);
        }
        if shown {
            self.emit_presence(person);
        }
    }

    /// `from` lost what we told them.
    pub(super) fn give_presence_again(&mut self, from: &IdentityKey) {
        for d in self.devices_of(from).to_vec() {
            self.st.status_given.remove(&d);
            self.statuses.told.remove(&d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, PEER};
    use super::super::devices::tests::two_devices;
    use super::*;

    const SHOWN: Sharing = Sharing {
        with: Audience::Contacts,
        invisible: false,
    };

    impl Bench {
        fn shares(&mut self, with: Audience, invisible: bool) {
            let sharing = Sharing { with, invisible };
            self.e.command(Command::SetSharing(sharing));
        }

        fn befriends(&mut self, other: &mut Self) {
            self.gets_devices_of(other);
            self.gets_keys_of(other);
            let (id, name) = (other.e.me(), "Friend".into());
            self.e.command(Command::AddContact { id, name });
        }

        fn sees(&self, other: &Self) -> Presence {
            self.e.presence_of(&other.e.me())
        }

        /// What the interface was told of who is online.
        fn presences(&self) -> Vec<(IdentityKey, Presence)> {
            let told = std::iter::from_fn(|| self.events.try_recv().ok());
            let presence = |e| match e {
                Event::Presence { id, presence } => Some((id, presence)),
                _ => None,
            };
            told.filter_map(presence).collect()
        }

        /// As if this long passed.
        fn wait(&mut self, time: Duration) {
            let all = &mut self.e.statuses;
            all.told.values_mut().for_each(|t| t.again -= time);
            all.heard.values_mut().for_each(|h| h.until -= time);
            self.e.maintenance(now_millis());
        }
    }

    /// The relay carries everything, until nothing is left. How many signals
    /// there were.
    async fn relay(all: &mut [&mut Bench]) -> usize {
        let mut signals = 0;
        loop {
            let mut sent = Vec::new();
            for b in all.iter_mut() {
                // each time tells one of them at least
                for _ in 0..b.e.statuses.due.len() {
                    b.e.tell_some();
                }
                sent.extend(b.relay_asked().await);
            }
            let mut any = false;
            for m in sent {
                let (to, payload, signal) = match m {
                    ClientMsg::Send { to, payload, .. } => (to, payload, false),
                    ClientMsg::Signal { to, payload } => (to, payload, true),
                    _ => continue,
                };
                any = true;
                signals += usize::from(signal);
                for b in &mut *all {
                    let us = b.device();
                    let Some(to) = to.iter().find(|r| r.who == us) else {
                        continue;
                    };
                    match signal {
                        true => b.e.signaled(&payload),
                        false => b.e.deliver(now_millis(), to.tag, payload.clone()),
                    }
                }
            }
            if !any {
                return signals;
            }
        }
    }

    /// Two friends, connected.
    async fn friends(what: &str) -> (Bench, Bench) {
        let mut ann = Bench::new(&format!("{what}-ann"));
        let mut bob = Bench::new(&format!("{what}-bob"));
        for b in [&mut ann, &mut bob] {
            b.online();
            b.e.connected = true;
        }
        ann.befriends(&mut bob);
        bob.befriends(&mut ann);
        relay(&mut [&mut ann, &mut bob]).await;
        (ann, bob)
    }

    #[tokio::test]
    async fn the_core_stays_awake_until_everyone_is_told() {
        let mut b = Bench::new("status-due");
        (b.e.dirty, b.e.held) = Default::default();
        assert!(!b.e.is_busy());
        b.e.statuses.due.insert(*PEER);
        assert!(b.e.is_busy());
    }

    #[tokio::test]
    async fn nobody_is_told_unless_asked_to() {
        let (mut ann, mut bob) = friends("quiet").await;
        ann.e.maintenance(now_millis());
        assert!(ann.e.statuses.told.is_empty() && ann.e.st.status_given.is_empty());
        // who does not tell does not see either
        bob.shares(Audience::Contacts, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.e.st.status_keys.len(), 1);
        assert_eq!((ann.sees(&bob), bob.sees(&ann)), Default::default());
        assert!(ann.presences().is_empty());
        // they see each other as soon as both do
        ann.shares(Audience::Contacts, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Online);
        assert_eq!(bob.sees(&ann), Presence::Online);
        assert_eq!(ann.presences(), [(bob.e.me(), Presence::Online)]);
        ann.shares(Audience::Nobody, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!((ann.sees(&bob), bob.sees(&ann)), Default::default());
        assert_eq!(ann.presences(), [(bob.e.me(), Presence::Offline)]);
        assert_eq!(
            bob.presences().last(),
            Some(&(ann.e.me(), Presence::Offline))
        );
        ann.shares(Audience::Contacts, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Online, "asked again");
    }

    #[tokio::test]
    async fn someone_invisible_still_sees_the_others() {
        let (mut ann, mut bob) = friends("invisible").await;
        ann.shares(Audience::Contacts, false);
        bob.shares(Audience::Contacts, true);
        relay(&mut [&mut ann, &mut bob]).await;
        assert!(bob.e.st.status_given.is_empty(), "nothing said");
        assert_eq!(ann.sees(&bob), Presence::Offline);
        assert_eq!(bob.sees(&ann), Presence::Online);
        for (invisible, seen) in [(false, Presence::Online), (true, Presence::Offline)] {
            bob.shares(Audience::Contacts, invisible);
            relay(&mut [&mut ann, &mut bob]).await;
            assert_eq!(ann.sees(&bob), seen);
        }
        bob.e.maintenance(now_millis());
        assert!(bob.e.statuses.told.is_empty());
        assert_eq!(bob.sees(&ann), Presence::Online);
    }

    #[tokio::test]
    async fn who_does_not_want_to_be_disturbed_shows_it() {
        let (mut ann, mut bob) = friends("busy").await;
        for b in [&mut ann, &mut bob] {
            b.e.command(Command::SetSharing(SHOWN));
        }
        relay(&mut [&mut ann, &mut bob]).await;
        ann.presences();
        for (do_not_disturb, seen) in [(true, Presence::Busy), (false, Presence::Online)] {
            bob.e.command(Command::SetAlerts(AlertSettings {
                do_not_disturb,
                ..Default::default()
            }));
            relay(&mut [&mut ann, &mut bob]).await;
            assert_eq!(ann.presences(), [(bob.e.me(), seen)]);
        }
    }

    #[tokio::test]
    async fn someone_who_goes_quiet_is_no_longer_shown() {
        let (mut ann, mut bob) = friends("gone").await;
        for b in [&mut ann, &mut bob] {
            b.e.command(Command::SetSharing(SHOWN));
        }
        relay(&mut [&mut ann, &mut bob]).await;
        // still there: they say it now and then, without a message
        for _ in 0..4 {
            for b in [&mut ann, &mut bob] {
                b.wait(AGAIN);
            }
            assert_eq!(relay(&mut [&mut ann, &mut bob]).await, 2);
            assert_eq!(ann.sees(&bob), Presence::Online);
        }
        for b in [&mut ann, &mut bob] {
            b.wait(Duration::ZERO);
        }
        assert_eq!(relay(&mut [&mut ann, &mut bob]).await, 0, "not yet");
        ann.presences();
        ann.wait(LASTS - Duration::from_secs(1));
        assert_eq!(ann.sees(&bob), Presence::Online);
        ann.wait(Duration::from_secs(1));
        assert_eq!(ann.presences(), [(bob.e.me(), Presence::Offline)]);

        // an app that stops says so
        bob.wait(AGAIN);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Online);
        bob.e.go_offline();
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Offline);
    }

    #[tokio::test]
    async fn after_a_cut_those_who_are_there_say_so_again() {
        let (mut ann, mut bob) = friends("cut").await;
        for b in [&mut ann, &mut bob] {
            b.e.command(Command::SetSharing(SHOWN));
        }
        relay(&mut [&mut ann, &mut bob]).await;
        for there in [true, false] {
            bob.e.connected = there;
            ann.e.connected = false;
            ann.e.share_presence_again();
            ann.e.tell_some();
            assert!(ann.relay_asked().await.is_empty(), "no relay");
            ann.e.connected = true;
            relay(&mut [&mut ann, &mut bob]).await;
            ann.wait(CHECKED - Duration::from_secs(1));
            assert_eq!(ann.sees(&bob), Presence::Online, "not known yet");
            ann.wait(Duration::from_secs(1));
            assert_eq!(ann.sees(&bob) == Presence::Online, there);
        }
        ann.e.connected = false;
        ann.e.go_offline();
        assert!(ann.relay_asked().await.is_empty(), "no relay to tell");
    }

    #[tokio::test]
    async fn what_the_relay_sends_again_or_late_says_nothing() {
        let (mut ann, mut bob) = friends("replay").await;
        for b in [&mut ann, &mut bob] {
            b.e.command(Command::SetSharing(SHOWN));
        }
        relay(&mut [&mut ann, &mut bob]).await;
        bob.wait(AGAIN);
        bob.e.tell_some();
        let sent = bob.relay_asked().await;
        let [ClientMsg::Signal { payload, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        ann.e.signaled(payload);
        bob.e.go_offline();
        relay(&mut [&mut ann, &mut bob]).await;
        ann.e.signaled(payload);
        assert_eq!(ann.sees(&bob), Presence::Offline, "again");
        ann.e.signaled(&[7; 60]);
        ann.e.signaled(&[]);

        ann.e.statuses.heard.clear();
        let (seal, _) = &bob.e.st.status_given[&ann.device()];
        let now = now_millis();
        let lasts = LASTS.as_millis() as u64;
        let mut hears = |at, presence| {
            let ask = false;
            let beat = Beat { at, presence, ask };
            ann.e.signaled(&seal.seal(&sealable(&Word::Beat(beat))));
            ann.sees(&bob)
        };
        for at in [0, now - lasts, now + lasts + 60_000] {
            assert_eq!(hears(at, Presence::Online), Presence::Offline, "{at}");
        }
        assert_eq!(hears(now - lasts / 2, Presence::Busy), Presence::Busy);
        assert_eq!(hears(now + lasts / 2, Presence::Online), Presence::Online);
    }

    #[test]
    fn the_relay_cannot_tell_what_a_signal_says_by_its_length() {
        use Presence::*;
        let len = |presence, ask| {
            let at = 1_800_000_000_000;
            encode(&Beat { at, presence, ask }).unwrap().len()
        };
        for p in [Offline, Busy, Online] {
            assert_eq!([len(p, true), len(p, false)], [len(Online, true); 2]);
        }
    }

    #[tokio::test]
    async fn members_of_our_groups_are_told_if_we_want_so() {
        let (mut ann, mut bob) = friends("members").await;
        let (name, members) = ("Club".into(), vec![bob.e.me()]);
        ann.e.command(Command::CreateGroup { name, members });
        relay(&mut [&mut ann, &mut bob]).await;
        // members, and no longer friends
        let (a, b) = (ann.e.me(), bob.e.me());
        ann.e.command(Command::RemoveContact(b));
        bob.e.command(Command::RemoveContact(a));
        ann.shares(Audience::Contacts, false);
        bob.shares(Audience::Groups, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Online);
        assert_eq!(bob.sees(&ann), Presence::Offline);
        ann.shares(Audience::Groups, false);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(bob.sees(&ann), Presence::Online);

        // who is blocked is neither seen nor told
        ann.presences();
        ann.e.command(Command::Block(b));
        assert_eq!(ann.presences(), [(b, Presence::Offline)]);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(bob.sees(&ann), Presence::Offline);
        bob.wait(AGAIN);
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Offline);
        ann.e.command(Command::Unblock(b));
        for b in [&mut ann, &mut bob] {
            b.wait(AGAIN);
        }
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(ann.sees(&bob), Presence::Online);
        assert_eq!(bob.sees(&ann), Presence::Online);
    }

    #[tokio::test]
    async fn someone_is_there_as_long_as_one_of_their_devices_is() {
        let mut bob = Bench::new("both-bob");
        let (mut main, mut second) = two_devices("both");
        for b in [&mut bob, &mut main, &mut second] {
            b.online();
            b.e.connected = true;
        }
        bob.befriends(&mut main);
        bob.gets_keys_of(&mut second);
        main.befriends(&mut bob);
        main.gets_keys_of(&mut second);
        second.gets_keys_of(&mut main);
        second.gets_devices_of(&bob);
        second.gets_keys_of(&mut bob);
        relay(&mut [&mut bob, &mut main, &mut second]).await;
        // the choice is that of all their devices
        bob.e.command(Command::SetSharing(SHOWN));
        main.e.command(Command::SetSharing(SHOWN));
        relay(&mut [&mut bob, &mut main, &mut second]).await;
        assert_eq!(second.e.st.sharing, SHOWN);
        assert_eq!(bob.e.statuses.heard.len(), 2);
        bob.presences();
        main.e.go_offline();
        relay(&mut [&mut bob, &mut main, &mut second]).await;
        assert_eq!(bob.presences(), [], "the other is there");
        let (us, gone) = (main.e.me(), [second.device()]);
        bob.e.presence_left(&us, &gone);
        assert_eq!(bob.presences(), [(us, Presence::Offline)]);
        assert!(!bob.e.st.status_given.contains_key(&gone[0]));
    }

    #[test]
    fn a_key_serves_for_a_week() {
        assert!(serves(5, 5) && serves(5, 4), "a clock may go back");
        assert!(serves(5, 5 + KEY_LASTS_MS - 1));
        assert!(!serves(5, 5 + KEY_LASTS_MS));
    }

    #[tokio::test]
    async fn a_key_is_given_again_when_it_is_old_or_lost() {
        let (mut ann, mut bob) = friends("keys").await;
        for b in [&mut ann, &mut bob] {
            b.e.command(Command::SetSharing(SHOWN));
        }
        relay(&mut [&mut ann, &mut bob]).await;
        let (a, b) = (ann.device(), bob.device());
        let made = |ann: &Bench| ann.e.st.status_given[&b].1;
        ann.e.st.status_given.get_mut(&b).unwrap().1 -= KEY_LASTS_MS;
        let old = made(&ann);
        ann.wait(AGAIN);
        assert_eq!(relay(&mut [&mut ann, &mut bob]).await, 0, "a message");
        assert!(made(&ann) > old);
        bob.e.st.status_keys.clear();
        bob.e.statuses.heard.clear();
        ann.e.direct(bob.e.me(), 0, DirectContent::Restored);
        ann.e.maintenance(now_millis());
        relay(&mut [&mut ann, &mut bob]).await;
        assert!(bob.e.st.status_keys.contains_key(&a));
        assert_eq!(bob.sees(&ann), Presence::Online);
    }

    #[tokio::test]
    async fn keys_of_strangers_are_kept_up_to_a_limit() {
        let mut b = Bench::new("strangers-keys");
        let beat = Beat {
            at: now_millis(),
            presence: Presence::Online,
            ask: false,
        };
        b.e.command(Command::SetSharing(SHOWN));
        let gives = |b: &mut Bench, from| {
            b.e.presence_key(from, from, &random(), beat);
            b.e.st.status_keys.contains_key(&from)
        };
        b.friend();
        let (name, members) = ("Club".into(), vec![*PEER]);
        b.e.command(Command::CreateGroup { name, members });
        let blocked = random();
        b.e.command(Command::Block(blocked));
        assert!(!gives(&mut b, blocked));
        let us = b.e.me();
        assert!(!gives(&mut b, us));
        for _ in 0..KEYS_OF_STRANGERS {
            assert!(gives(&mut b, random()));
        }
        assert!(b.presences().is_empty(), "strangers are not shown");
        assert!(b.e.statuses.heard.is_empty());
        assert!(!gives(&mut b, random()));
        assert!(gives(&mut b, *PEER), "a friend");
    }

    fn status(text: &str, until: Option<u64>) -> Option<Status> {
        let text = text.into();
        Some(Status { text, until })
    }

    #[tokio::test]
    async fn a_status_goes_to_contacts_and_groups_until_it_is_over() {
        let (mut ann, mut bob) = friends("status").await;
        let (name, members) = ("Club".into(), vec![bob.e.me()]);
        ann.e.command(Command::CreateGroup { name, members });
        relay(&mut [&mut ann, &mut bob]).await;
        let g = *bob.e.st.groups.keys().next().unwrap();
        let (a, b) = (ann.e.me(), bob.e.me());
        // so that each says who they are there
        bob.e.introduce(&g);
        relay(&mut [&mut ann, &mut bob]).await;
        let soon = now_millis() + 60_000;
        ann.e
            .command(Command::SetStatus(status("  On\na train ", Some(soon))));
        relay(&mut [&mut ann, &mut bob]).await;
        let shown = |bob: &Bench| {
            let person = &bob.e.group_view(&g).unwrap().people;
            let person = person.iter().find(|(p, _)| *p == a).unwrap();
            let contact = bob.e.contact_view(&a).unwrap().status;
            assert_eq!(person.1.status, contact);
            contact
        };
        let train = status("Ona train", Some(soon));
        assert_eq!(shown(&bob), train);
        assert_eq!(ann.e.snapshot().status, train);
        // those who come later get it with our name
        ann.e.command(Command::SetDisplayName("Ann".into()));
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(shown(&bob), train);
        // the groups that the interface is told of
        let told = |bob: &Bench| {
            let events = std::iter::from_fn(|| bob.events.try_recv().ok());
            let group = |e| match e {
                Event::Group(g) => Some(g.id),
                _ => None,
            };
            events.filter_map(group).collect::<Vec<_>>()
        };
        told(&bob);
        for b in [&mut ann, &mut bob] {
            b.e.maintenance(soon - 1);
        }
        assert_eq!((shown(&bob), told(&bob)), (train, vec![]));
        for b in [&mut ann, &mut bob] {
            b.e.maintenance(soon);
        }
        assert_eq!(told(&bob), [g]);
        assert_eq!((shown(&bob), ann.e.snapshot().status), (None, None));
        assert!(ann.envelopes().await.is_empty(), "everyone knew");

        ann.e.command(Command::SetStatus(status("Back", None)));
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(shown(&bob), status("Back", None));
        ann.e.command(Command::SetStatus(status("Back", None)));
        assert!(ann.envelopes().await.is_empty(), "the same");
        ann.e.command(Command::SetStatus(status(" ", None)));
        relay(&mut [&mut ann, &mut bob]).await;
        assert_eq!(shown(&bob), None);
        // cut to size, and never one that is over
        let long = status(&"é".repeat(MAX_STATUS + 1), None);
        ann.e.peer_status(b, long);
        let kept = ann.e.contact_view(&b).unwrap().status.unwrap();
        assert_eq!(kept.text.chars().count(), MAX_STATUS);
        ann.e.peer_status(b, status("Old", Some(1)));
        assert_eq!(ann.e.contact_view(&b).unwrap().status, None);
    }
}
