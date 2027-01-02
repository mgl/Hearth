//! Who is behind a device, and the devices of who we write to.
//!
//! The rest of the engine speaks of people, by their ID. The relay, sessions
//! and sender keys know devices only: this is where one becomes the other.

use super::*;

/// Before asking again for the devices or the keys of someone the relay does
/// not have them of, in seconds: they have just joined, or their relay
/// crashed before it kept them and they bring them back once they notice,
/// within [`clos_proto::KEEP_ALIVE_SECS`]. Later ones are left to
/// maintenance.
const ASK_AGAIN: [u64; 4] = [1, 5, 5, 6];

/// What the relay has, asked again a few times while it answers that it has
/// nothing. No answer at all ends it: the connection is gone, and the next
/// one asks.
pub(super) async fn ask_again<T, F>(mut ask: impl FnMut() -> F) -> Option<T>
where
    F: Future<Output = Option<Option<T>>>,
{
    let mut answer = ask().await;
    for wait in ASK_AGAIN {
        let Some(None) = answer else { break };
        rt::sleep(Duration::from_secs(wait)).await;
        answer = ask().await;
    }
    answer.flatten()
}
/// How long we take the relay's word that it keeps our list, in ms: it forgets
/// one that nobody asks for, long after.
const RECORD_AGAIN_MS: u64 = 24 * 3600 * 1000;

/// A member who takes devices off again and again has the administrators
/// give their groups a new secret at once the first time, then once in so
/// long: each one is told to every member.
pub(super) const REKEY_EVERY: Duration = Duration::from_mins(10);

/// Since when each one waits, and the groups that are still to get a new
/// secret for them, with the one they have.
#[derive(Default)]
pub(super) struct Rekeys(pub(super) HashMap<IdentityKey, (Instant, BTreeMap<GroupId, [u8; 32]>)>);

impl Engine {
    /// The devices of `person` we write to; none when we do not know them yet.
    pub(super) fn devices_of(&self, person: &IdentityKey) -> &[IdentityKey] {
        let known = self.st.people.get(person);
        known.map_or(&[], |p| p.devices.keys())
    }

    /// The person who has `device`, if we know them.
    pub(super) fn owner(&self, device: &IdentityKey) -> Option<IdentityKey> {
        if self.st.own_devices.keys().any(|d| d == *device) {
            return Some(self.me());
        }
        let mut people = self.st.people.iter();
        let (person, _) = people.find(|(_, p)| p.devices.keys().contains(device))?;
        Some(*person)
    }

    /// Whom `device` speaks for, as `claim`, which came with its message, or
    /// as we know already.
    pub(super) fn speaker(
        &mut self,
        device: &IdentityKey,
        claim: Option<Claim>,
    ) -> Option<IdentityKey> {
        if let Some(claim) = claim
            && let Ok(devices) = claim.devices.verify(&claim.person)
            && devices.keys().contains(device)
            // a device that joined two identities stays with the first
            && self.owner(device).is_none_or(|p| p == claim.person)
        {
            if claim.person == self.me() {
                self.own_devices_learnt(claim.devices);
            }
            let new = !self.st.people.contains_key(&claim.person);
            self.learn(devices);
            if new {
                self.met(claim.person);
            }
        }
        self.owner(device)
    }

    /// Keep `devices` unless we know a later list, then send its person what
    /// waited for it.
    pub(super) fn learn(&mut self, devices: Devices) {
        let person = *devices.root();
        if person == self.me() {
            return;
        }
        let first = !self.st.people.contains_key(&person);
        if first {
            let p = crate::store::Person { devices };
            self.st.people.insert(person, p);
        } else {
            let known = self.st.people.get_mut(&person).unwrap();
            let before = known.devices.keys().to_vec();
            if !known.devices.update(devices) {
                return;
            }
            let there = known.devices.keys();
            let gone: Vec<_> = before.into_iter().filter(|d| !there.contains(d)).collect();
            if !gone.is_empty() {
                self.devices_left(&person, &gone);
            }
            // they pass on what we say to those we do not know, until then.
            // Not to a stranger, whom an answer tells that this app runs
            if self.welcome(&person) {
                self.send_direct(person, DirectContent::Devices, None);
            }
        }
        self.dirty = true;
        if first {
            self.reached(person);
        }
    }

    /// Now that we know the devices of `person`, send what waited.
    fn reached(&mut self, person: IdentityKey) {
        // each of its devices gets the group keys that wait for it
        let devices = self.devices_of(&person).to_vec();
        for own in self.st.own_keys.values_mut() {
            if own.sent_to.remove(&person) {
                own.sent_to.extend(&devices);
            }
        }
        for p in self.st.pending_plain.remove(&person).into_iter().flatten() {
            self.send_direct(person, p.content, p.msg);
        }
        for e in self
            .st
            .pending_envelopes
            .remove(&person)
            .into_iter()
            .flatten()
        {
            let to = devices.iter().map(|d| (*d, e.tagger.tag(d))).collect();
            self.enqueue_with(to, e.payload, e.msg, false, None, false);
        }
    }

    /// `gone` are no longer devices of `person`: they read nothing more.
    pub(super) fn devices_left(&mut self, person: &IdentityKey, gone: &[IdentityKey]) {
        let me = self.me();
        for d in gone {
            self.st.sessions.forget(d);
            self.st.list_sent.remove(d);
            self.st.heard.remove(d);
            self.st.passes.remove(d);
            self.st.pass_told.remove(d);
            self.st.pending_plain.remove(d);
        }
        self.presence_left(person, gone);
        let shared = |g: &&Group| g.state.members.contains(person);
        let groups: Vec<GroupId> = self
            .st
            .groups
            .values()
            .filter(shared)
            .map(|g| g.state.id)
            .collect();
        let mut ours = BTreeMap::new();
        for g in groups {
            for key in self.st.groups[&g].state.keys() {
                for d in gone {
                    self.st.group_keys.remove_member(&key, d);
                }
                self.st.own_keys.remove(&key);
            }
            let state = &self.st.groups[&g].state;
            if state.rank(&me).is_some() {
                ours.insert(g, state.secret);
            }
        }
        if ours.is_empty() {
            return;
        }
        // our own devices are ours to take off
        if *person != me {
            match self.rekeys.0.get_mut(person) {
                // the secret of now: another administrator may have given one
                Some((_, late)) => return late.extend(ours),
                None => {
                    let since = (Instant::now(), BTreeMap::new());
                    self.rekeys.0.insert(*person, since);
                }
            }
        }
        self.rekey(ours);
    }

    /// Give these groups another secret than the one they had.
    fn rekey(&mut self, groups: BTreeMap<GroupId, [u8; 32]>) {
        for (g, secret) in groups {
            self.edit_group(g, GroupEdit::Rekey(secret));
        }
    }

    /// Give their new secret to the groups that waited for it until `now`.
    pub(super) fn rekey_late(&mut self, now: Instant) {
        let due = |_: &IdentityKey, (since, _): &mut (Instant, BTreeMap<GroupId, [u8; 32]>)| {
            now.duration_since(*since) >= REKEY_EVERY
        };
        let due: Vec<_> = self.rekeys.0.extract_if(due).collect();
        for (_, (_, late)) in due {
            self.rekey(late);
        }
    }

    /// What waits for `person` or for one of their devices is not sent.
    pub(super) fn drop_waiting(&mut self, person: &IdentityKey) {
        for d in self.devices_of(person).to_vec() {
            self.st.pending_plain.remove(&d);
        }
        self.st.pending_plain.remove(person);
    }

    /// Ask the relay for what messages to `to` wait for: the prekeys of a
    /// device, or the devices of a person.
    pub(super) fn request_keys(&mut self, to: IdentityKey) {
        if self.owner(&to).is_some() {
            self.request_bundle(to);
        } else {
            self.request_devices(to);
        }
    }

    fn request_devices(&mut self, person: IdentityKey) {
        if !self.anon_connected || !self.inflight.insert(person) {
            return;
        }
        let (net, tx) = (self.anon.clone(), self.internal_tx.clone());
        rt::spawn(async move {
            let data = ask_again(|| record_answer(&net, &person)).await;
            let _ = tx.send(Internal::Devices(person, data));
        });
    }

    /// The relay's answer to [`Engine::request_devices`].
    pub(super) fn devices_answer(&mut self, person: IdentityKey, data: Option<Vec<u8>>) {
        self.inflight.remove(&person);
        // none: they never connected to this relay. Asked again by maintenance
        let Some(data) = data else { return };
        match open_record(&person, &data) {
            Ok((list, _)) if person == self.me() => self.own_devices_learnt(list),
            Ok((_, devices)) => self.learn(devices),
            Err(e) => self.error(text!(
                "Invalid devices for %{who}: %{error}",
                who = short(&person),
                error = e
            )),
        }
    }

    /// Whether the relay has our present list, at `now`. Not for a clock that
    /// went back: there is no telling how long ago it was.
    pub(super) fn devices_kept(&self, now: u64) -> bool {
        let version = self.st.own_devices.version();
        let kept = |(v, at): (u64, u64)| {
            v == version && now.checked_sub(at).is_some_and(|ago| ago < RECORD_AGAIN_MS)
        };
        self.st.devices_kept.is_some_and(kept)
    }

    /// Have the relay keep our list, for those who only have our ID. Only
    /// the main device can: it has the key of the identity.
    pub(super) fn publish_devices(&mut self) {
        let Some(root) = &self.st.root else {
            if self.check_devices {
                self.request_devices(self.me());
            }
            return;
        };
        let record = match root.record(&self.st.own_devices) {
            Ok(r) => r,
            Err(e) => return self.error(text!("Could not sign our devices: %{error}", error = e)),
        };
        let (version, costs) = (record.version, self.devices_cost);
        let (wallet, tx, me) = (self.wallet.clone(), self.internal_tx.clone(), self.me());
        rt::spawn(async move {
            match put_record(&wallet, record, costs).await {
                Ok(()) => {
                    let _ = tx.send(Internal::DevicesKept(version));
                }
                Err(ErrorCode::BadRequest) => {
                    // it has one we signed since the backup we come from
                    let data = get_record(&wallet.anon, &me).await;
                    let _ = tx.send(Internal::Devices(me, data));
                }
                Err(e) => {
                    tracing::warn!("the relay did not take our devices: {e:?}");
                    let _ = tx.send(Internal::DevicesNotKept);
                }
            }
        });
    }

    /// What tells `device` who we are, until it has heard it. A message
    /// that `may_be_lost` does not count.
    pub(super) fn claim_for(&mut self, device: &IdentityKey, may_be_lost: bool) -> Option<Claim> {
        let version = self.st.own_devices.version();
        let told = self.st.list_sent.get(device) == Some(&version);
        if !may_be_lost {
            self.st.list_sent.insert(*device, version);
        }
        // it may have missed the messages before one that repeats the
        // session's handshake
        (!told || self.st.sessions.handshake(device).is_some()).then(|| Claim {
            person: self.me(),
            devices: self.st.own_devices.clone(),
        })
    }
}

/// What the relay keeps for `person`. Nothing for an ID that is the one of
/// nobody: there is nowhere to ask.
async fn get_record(net: &Net, person: &IdentityKey) -> Option<Vec<u8>> {
    record_answer(net, person).await.flatten()
}

/// The record of `person` if the relay answers, which it may not have.
async fn record_answer(net: &Net, person: &IdentityKey) -> Option<Option<Vec<u8>>> {
    let (req, slot) = (transfer::next_req(), record_slot(person)?);
    let ask = ClientMsg::GetRecord { req, slot };
    match net.request(req, ask, Duration::from_secs(8)).await {
        Some(ServerMsg::Record { data, .. }) => Some(data),
        _ => None,
    }
}

/// Send `record`. The relay asks a token for the first one only, and refuses
/// with `BadRequest` one it has a later one for. When it surely `costs` one,
/// it goes with it at once: sent twice, it delays the first message by seconds
/// on a slow link.
async fn put_record(wallet: &Wallet, record: Record, costs: bool) -> Result<(), ErrorCode> {
    let mut token = None;
    if costs {
        // without one, the relay says what is wrong
        token = wallet.take(1).await.ok().and_then(|mut t| t.pop());
    }
    let mut refused = false;
    loop {
        let (req, paid) = (transfer::next_req(), token.is_some());
        let record = Box::new(record.clone());
        let put = ClientMsg::PutRecord { req, record, token };
        let reply = wallet.anon.request(req, put, transfer::RESPONSE_TIMEOUT);
        match reply.await {
            Some(ServerMsg::RecordStored { .. }) => return Ok(()),
            Some(ServerMsg::Error { code, .. }) if code == ErrorCode::BadToken => {
                if paid {
                    // they are of another day, or of the relay before it
                    // started again: get others
                    wallet.clear();
                    if refused {
                        return Err(code);
                    }
                    refused = true;
                }
                // none, or the relay cannot be reached: later
                token = wallet.take(1).await.map_err(|_| code)?.pop();
            }
            Some(ServerMsg::Error { code, .. }) => return Err(code),
            _ => return Err(ErrorCode::Internal),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::bench::Bench;
    use super::super::send::PENDING_ENVELOPES_MAX;
    use super::*;
    use clos_crypto::devices::{Device, Root, SignedDevices};
    use clos_crypto::token::{Grant, Issuer};

    /// What the relay is to hand to each of `to`.
    #[derive(Clone)]
    pub(in crate::engine) struct Envelope {
        to: Vec<Recipient>,
        pub(in crate::engine) payload: Vec<u8>,
    }

    impl Bench {
        /// The relay gives this one what is for it in `e`.
        pub(in crate::engine) fn gets(&mut self, e: &Envelope) {
            let us = self.device();
            for r in e.to.iter().filter(|r| r.who == us) {
                self.e.deliver(now_millis(), r.tag, e.payload.clone());
            }
        }

        pub(in crate::engine) fn device(&self) -> IdentityKey {
            self.e.id.public
        }

        pub(in crate::engine) fn online(&mut self) {
            self.e.anon_event(NetEvent::Connected {
                one_time_remaining: 0,
                signed_prekey: Some([0; 32]),
                pass: None,
                max_file: MAX_FILE,
                keep_messages: 2_592_000,
                keep_files: 2_592_000,
                waking: Default::default(),
                name: String::new(),
                tcp: false,
                standing: None,
            });
        }

        /// What the relay was asked since the last call.
        pub(in crate::engine) async fn relay_asked(&mut self) -> Vec<ClientMsg> {
            self.saved();
            tokio::task::yield_now().await;
            std::iter::from_fn(|| self.anon_out.try_recv().ok()).collect()
        }

        /// The recipients and content of the messages sent since the last
        /// call.
        pub(in crate::engine) async fn envelopes(&mut self) -> Vec<(Vec<IdentityKey>, Envelope)> {
            let sent = |m| match m {
                ClientMsg::Send { to, payload, .. } => {
                    let who = to.iter().map(|r| r.who).collect();
                    Some((who, Envelope { to, payload }))
                }
                _ => None,
            };
            self.relay_asked()
                .await
                .into_iter()
                .filter_map(sent)
                .collect()
        }

        /// The relay gives this one the prekeys of `other`.
        pub(in crate::engine) fn gets_keys_of(&mut self, other: &mut Self) {
            let id = other.e.id.clone();
            let bundle = PrekeyBundle {
                key: id.key().clone(),
                signed_prekey: other.e.st.prekeys.signed_prekey(&id),
                one_time: None,
            };
            let bundle = Some(Box::new(bundle));
            self.e.internal(Internal::Bundle(id.public, bundle));
        }

        /// The relay gives this one the devices of `other`.
        pub(in crate::engine) fn gets_devices_of(&mut self, other: &Self) {
            let root = other.e.st.root.as_ref().unwrap();
            let record = root.record(&other.e.st.own_devices).unwrap();
            let data = Some(record.data);
            self.e.internal(Internal::Devices(root.public(), data));
        }

        pub(in crate::engine) fn writes(&mut self, conv: ConvId, body: &str) {
            self.e.command(Command::SendText {
                conv,
                channel: None,
                body: body.into(),
                reply: None,
            });
        }

        /// What was said in `conv`, and by whom.
        pub(in crate::engine) fn heard(&self, conv: ConvId) -> Vec<(IdentityKey, String)> {
            let all = self.e.st.history.get(&conv).into_iter().flatten();
            all.map(|m| (m.from, m.body.clone())).collect()
        }

        pub(in crate::engine) fn waits_for(&self, to: &IdentityKey) -> usize {
            self.e.st.pending_plain.get(to).map_or(0, |q| q.len())
        }
    }

    /// The relay carries what each of `all` sent, until nothing is left.
    pub(in crate::engine) async fn carry(all: &mut [&mut Bench]) {
        loop {
            let mut sent = Vec::new();
            for b in all.iter_mut() {
                sent.extend(b.envelopes().await);
            }
            if sent.is_empty() {
                return;
            }
            for (_, envelope) in sent {
                for b in all.iter_mut() {
                    b.gets(&envelope);
                }
            }
        }
    }

    pub(in crate::engine) fn listed(
        root: &Root,
        version: u64,
        devices: &[&Bench],
    ) -> SignedDevices {
        let joined = |b: &&Bench| Device::of(&b.e.id);
        root.sign(version, devices.iter().map(joined).collect())
            .unwrap()
    }

    /// Someone with a main device and another.
    pub(in crate::engine) fn two_devices(what: &str) -> (Bench, Bench) {
        let mut main = Bench::new(&format!("{what}-main"));
        let mut second = Bench::new(&format!("{what}-second"));
        let root = main.e.st.root.clone().unwrap();
        let list = listed(&root, 2, &[&main, &second]);
        main.e.st.own_devices = list.clone();
        second.e.st.own_devices = list;
        second.e.id = Arc::new(second.e.id.owned(&root.public()));
        second.e.st.identity = second.e.id.to_secret();
        second.e.st.me = root.public();
        second.e.st.root = None;
        (main, second)
    }

    fn claim(b: &Bench) -> Claim {
        Claim {
            person: b.e.me(),
            devices: b.e.st.own_devices.clone(),
        }
    }

    #[tokio::test]
    async fn every_device_of_someone_gets_what_we_send_and_speaks_for_them() {
        let mut alice = Bench::new("two-alice");
        let (mut main, mut second) = two_devices("two");
        for b in [&mut alice, &mut main, &mut second] {
            b.online();
        }
        let (us, bob) = (alice.e.me(), main.e.me());
        assert_eq!(bob, second.e.me());
        assert!(bob != main.device() && bob != second.device());
        alice.relay_asked().await;

        alice.writes(ConvId::Direct(bob), "hello");
        let asked = alice.relay_asked().await;
        let slot = record_slot(&bob).unwrap();
        assert!(
            matches!(asked[..], [ClientMsg::GetRecord { slot: s, .. }] if s == slot),
            "{asked:?}"
        );
        alice.gets_devices_of(&main);
        assert!(!alice.e.st.pending_plain.contains_key(&bob));
        let mut wanted: Vec<_> = alice
            .relay_asked()
            .await
            .into_iter()
            .filter_map(|m| match m {
                ClientMsg::FetchBundle { identity, .. } => Some(identity),
                _ => None,
            })
            .collect();
        wanted.sort_unstable();
        let mut both = vec![main.device(), second.device()];
        both.sort_unstable();
        assert_eq!(wanted, both);
        alice.gets_keys_of(&mut main);
        alice.gets_keys_of(&mut second);
        carry(&mut [&mut alice, &mut main, &mut second]).await;
        let conv = ConvId::Direct(us);
        for b in [&main, &second] {
            assert_eq!(b.heard(conv), [(us, "hello".into())]);
            assert_eq!(b.e.owner(&alice.device()), Some(us));
        }

        // they answer from either, without asking the relay who we are
        main.writes(conv, "from the main one");
        second.writes(conv, "from the other");
        for b in [&main, &second] {
            assert_eq!(b.waits_for(&alice.device()), 0);
            assert_eq!(b.waits_for(&us), 0);
        }
        carry(&mut [&mut alice, &mut main, &mut second]).await;
        let heard = alice.heard(ConvId::Direct(bob));
        assert_eq!(heard.len(), 3);
        assert!(heard[1..].iter().all(|(from, _)| *from == bob));
        assert_eq!(alice.e.st.contacts.len(), 1, "one person");
    }

    #[tokio::test]
    async fn a_group_reaches_every_device_of_its_members() {
        let mut alice = Bench::new("group-alice");
        let (mut main, mut second) = two_devices("group");
        for b in [&mut alice, &mut main, &mut second] {
            b.online();
        }
        let bob = main.e.me();
        let (name, members) = ("Club".into(), vec![bob]);
        alice.e.command(Command::CreateGroup { name, members });
        let g = *alice.e.st.groups.keys().next().unwrap();
        let club = ConvId::Group(g);
        alice.writes(club, "one");
        alice.writes(club, "two");
        assert_eq!(alice.e.st.pending_envelopes[&bob].len(), 2);
        let status = |b: &Bench| b.e.st.history[&club].back().unwrap().status;
        assert_eq!(status(&alice), MessageStatus::Pending);
        alice.gets_devices_of(&main);
        assert!(alice.e.st.pending_envelopes.is_empty());
        let sent_to = alice.e.st.own_keys[&g].sent_to.clone();
        assert_eq!(sent_to, BTreeSet::from([main.device(), second.device()]));
        alice.gets_keys_of(&mut main);
        alice.gets_keys_of(&mut second);
        carry(&mut [&mut alice, &mut main, &mut second]).await;
        let said = |b: &Bench| -> Vec<String> {
            let mut all: Vec<_> = b.heard(club).into_iter().map(|(_, m)| m).collect();
            all.sort();
            all
        };
        for b in [&mut main, &mut second] {
            assert_eq!(said(b), ["one", "two"]);
            b.e.command(Command::Accept(club));
            b.writes(club, "three");
        }
        carry(&mut [&mut alice, &mut main, &mut second]).await;
        assert_eq!(said(&alice), ["one", "three", "three", "two"]);
        let from = alice.heard(club).pop().unwrap().0;
        assert_eq!(from, bob, "whichever device");
        // the key went once
        assert_eq!(alice.waits_for(&main.device()), 0);
        alice.writes(club, "four");
        assert_eq!(alice.envelopes().await.len(), 1);
    }

    #[tokio::test]
    async fn a_device_speaks_for_those_who_listed_it_only() {
        let mut b = Bench::new("speaker");
        let (main, second) = two_devices("speaker");
        let (bob, device) = (main.e.me(), second.device());
        assert_eq!(b.e.speaker(&device, None), None, "nobody we know");
        let stranger = random();
        assert_eq!(b.e.speaker(&stranger, Some(claim(&main))), None);
        assert!(b.e.st.people.is_empty(), "nothing learnt from it");
        let lie = Claim {
            person: b.e.me(),
            ..claim(&main)
        };
        assert_eq!(b.e.speaker(&device, Some(lie)), None, "not their list");
        for _ in 0..2 {
            assert_eq!(b.e.speaker(&device, Some(claim(&main))), Some(bob));
            assert_eq!(b.e.st.strangers, [bob], "met once");
        }
        assert_eq!(b.e.speaker(&main.device(), None), Some(bob));

        // a second identity claims it, even with its consent
        let other = Root::generate();
        let theirs = Claim {
            person: other.public(),
            devices: listed(&other, 9, &[&second]),
        };
        assert_eq!(b.e.speaker(&device, Some(theirs)), Some(bob));
        assert!(!b.e.st.people.contains_key(&other.public()));

        // off the list, whatever it shows
        let root = main.e.st.root.clone().unwrap();
        let old = claim(&main);
        let alone = Claim {
            person: bob,
            devices: listed(&root, 3, &[&main]),
        };
        assert_eq!(b.e.speaker(&main.device(), Some(alone)), Some(bob));
        assert_eq!(b.e.speaker(&device, None), None);
        assert_eq!(b.e.speaker(&device, Some(old)), None);
        assert_eq!(b.e.devices_of(&bob), [main.device()]);

        // ours are not contacts
        let mut main = main;
        assert_eq!(main.e.speaker(&device, Some(claim(&second))), Some(bob));
        assert!(main.e.st.people.is_empty());
    }

    #[tokio::test]
    async fn a_device_hears_who_we_are_until_it_answers() {
        let mut alice = Bench::new("claim-alice");
        let mut bob = Bench::new("claim-bob");
        alice.gets_devices_of(&bob);
        alice.gets_keys_of(&mut bob);
        let device = bob.device();
        assert!(alice.e.claim_for(&device, true).is_some());
        assert!(alice.e.st.list_sent.is_empty(), "it may be lost");
        for _ in 0..2 {
            assert!(alice.e.claim_for(&device, false).is_some());
        }
        bob.online();
        alice.online();
        alice.writes(ConvId::Direct(bob.e.me()), "hello");
        carry(&mut [&mut alice, &mut bob]).await;
        bob.writes(ConvId::Direct(alice.e.me()), "hi");
        carry(&mut [&mut alice, &mut bob]).await;
        assert!(alice.e.claim_for(&device, false).is_none());
        let root = alice.e.st.root.clone().unwrap();
        alice.e.st.own_devices = listed(&root, 2, &[&alice]);
        assert!(alice.e.claim_for(&device, true).is_some(), "a new list");
        assert!(alice.e.claim_for(&device, false).is_some());
        assert!(alice.e.claim_for(&device, false).is_none());
    }

    #[tokio::test]
    async fn a_handshake_is_not_repeated_while_the_relay_keeps_it() {
        let mut alice = Bench::new("handshake-alice");
        let mut bob = Bench::new("handshake-bob");
        alice.gets_devices_of(&bob);
        alice.gets_keys_of(&mut bob);
        let device = bob.device();
        let conv = ConvId::Direct(bob.e.me());
        let light = |b: &Bench| b.e.st.sessions.handshake(&device).is_none();
        let taken = |b: &mut Bench| {
            for o in b.e.st.outbox.clone() {
                b.e.server_msg(ServerMsg::Sent {
                    req: o.req,
                    full: vec![],
                });
            }
        };
        // a call's messages are not kept for someone offline
        let decline = DirectContent::CallDecline { call: [1; 32] };
        alice.e.send_to_device(device, decline, None);
        taken(&mut alice);
        assert!(!light(&alice));
        alice.writes(conv, "hello");
        assert!(!light(&alice), "the relay may refuse it");
        taken(&mut alice);
        assert!(light(&alice) && alice.e.claim_for(&device, false).is_none());

        let now = now_millis();
        alice.e.maintenance(now + 59 * 60_000);
        assert!(light(&alice));
        alice.e.maintenance(now + HANDSHAKE_AGAIN_MS + 1);
        assert!(!light(&alice), "an hour later");
        // a relay that lost all, or another one
        for lost in [true, false] {
            alice.writes(conv, "again");
            taken(&mut alice);
            assert!(light(&alice));
            if lost {
                alice.e.net_event(NetEvent::Connected {
                    one_time_remaining: 0,
                    signed_prekey: None,
                    pass: None,
                    max_file: MAX_FILE,
                    keep_messages: 2_592_000,
                    keep_files: 2_592_000,
                    waking: Default::default(),
                    name: String::new(),
                    tcp: false,
                    standing: None,
                });
            } else {
                let (addr, pins) = ("127.0.0.1:9".into(), vec![]);
                alice.e.st.relay = Some(Relay { addr, pins });
                alice.e.relay_changed();
            }
            assert!(!light(&alice), "lost: {lost}");
        }
    }

    /// An answer would tell anyone who signs two lists that this app runs.
    #[tokio::test]
    async fn only_who_we_know_is_told_that_we_have_their_new_list() {
        let mut b = Bench::new("list-told");
        let (stranger, friend) = (random(), random());
        let (id, name) = (friend, "Friend".to_string());
        b.e.command(Command::AddContact { id, name });
        for (person, told) in [(stranger, false), (friend, true)] {
            b.has_devices(person, 1, &[random()]);
            b.e.st.pending_plain.clear();
            b.has_devices(person, 2, &[random()]);
            let waiting = b.e.st.pending_plain.values().flatten();
            let said = waiting.filter(|p| matches!(p.content, DirectContent::Devices));
            assert_eq!(said.count(), usize::from(told));
        }
    }

    #[tokio::test]
    async fn a_device_taken_off_the_list_reads_nothing_more() {
        let mut b = Bench::new("gone");
        let (person, kept, gone) = (random(), random(), random());
        b.has_devices(person, 1, &[kept, gone]);
        let mut groups = Vec::new();
        for (name, member) in [("ours", person), ("theirs", person), ("others", random())] {
            let (name, members) = (name.to_string(), vec![member]);
            let before: Vec<_> = b.e.st.groups.keys().copied().collect();
            b.e.command(Command::CreateGroup { name, members });
            let new = b.e.st.groups.keys().find(|g| !before.contains(g));
            groups.push(*new.unwrap());
        }
        let [ours, theirs, others] = groups[..] else {
            unreachable!()
        };
        let gr = b.e.st.groups.get_mut(&theirs).unwrap();
        gr.state.admins[0].id = person;
        let secret = |b: &Bench, g| b.e.st.groups[&g].state.secret;
        let me = b.e.me();
        let changes = |b: &Bench, g| b.e.st.groups[&g].state.changes_of(&me);
        for g in [ours, theirs, others] {
            b.writes(ConvId::Group(g), "hello");
            for d in [kept, gone] {
                b.e.sender_key(d, &OwnSenderKey::generate().distribution(g, &b.e.me()));
            }
        }
        let secrets = [ours, theirs, others].map(|g| secret(&b, g));
        b.has_devices(person, 1, &[kept]);
        assert_eq!(b.e.devices_of(&person), [kept, gone], "not a later list");
        b.e.dirty = false;
        while b.events.try_recv().is_ok() {}
        b.has_devices(person, 2, &[kept]);
        assert!(b.e.dirty);
        let told = std::iter::from_fn(|| b.events.try_recv().ok());
        let failed = told.filter(|e| matches!(e, Event::Error(_))).count();
        assert_eq!(failed, 0, "nothing to do in a group of others");
        assert_eq!(b.waits_for(&gone), 0);
        assert!(b.waits_for(&kept) > 0);
        assert_ne!(secret(&b, ours), secrets[0]);
        assert_eq!(changes(&b, ours), 2);
        assert_eq!(secret(&b, theirs), secrets[1], "up to its admin");
        assert_eq!(secret(&b, others), secrets[2]);
        for (g, there) in [(ours, false), (theirs, false), (others, true)] {
            assert_eq!(b.e.st.own_keys.contains_key(&g), there);
            assert!(b.e.st.group_keys.has(&g, &kept));
            assert_eq!(b.e.st.group_keys.has(&g, &gone), there);
        }
        // one more device costs nothing to those there
        b.writes(ConvId::Group(ours), "again");
        b.has_devices(person, 3, &[kept, gone]);
        assert!(b.e.st.own_keys.contains_key(&ours));
        assert_eq!(changes(&b, ours), 2);
    }

    #[tokio::test]
    async fn who_takes_devices_off_again_and_again_makes_a_new_secret_once_in_a_while() {
        let mut b = Bench::new("rekeys");
        let (person, stranger, kept, gone) = (random(), random(), random(), random());
        let (name, members) = ("ours".to_string(), vec![person]);
        b.e.command(Command::CreateGroup { name, members });
        let g = *b.e.st.groups.keys().next().unwrap();
        let secret = |b: &Bench| b.e.st.groups[&g].state.secret;
        let mut version = 0;
        let mut on_and_off = |b: &mut Bench, who| {
            for devices in [&[kept, gone][..], &[kept]] {
                version += 1;
                b.has_devices(who, version, devices);
            }
        };
        on_and_off(&mut b, stranger);
        assert!(b.e.rekeys.0.is_empty(), "no group of ours has them");
        let first = secret(&b);
        on_and_off(&mut b, person);
        let second = secret(&b);
        assert_ne!(second, first, "at once");
        on_and_off(&mut b, person);
        assert_eq!(secret(&b), second, "not so soon");
        // another administrator gave one since, which the device knows too
        b.e.st.groups.get_mut(&g).unwrap().state.secret = [9; 32];
        on_and_off(&mut b, person);
        let since = b.e.rekeys.0[&person].0;
        b.e.rekey_late(since + REKEY_EVERY - Duration::from_millis(1));
        assert_eq!(secret(&b), [9; 32]);
        b.e.rekey_late(since + REKEY_EVERY);
        assert_ne!(secret(&b), [9; 32]);
        assert!(b.e.rekeys.0.is_empty());
        // and then nothing waits
        let third = secret(&b);
        on_and_off(&mut b, person);
        let fourth = secret(&b);
        assert_ne!(fourth, third);
        let since = b.e.rekeys.0[&person].0;
        b.e.rekey_late(since + REKEY_EVERY);
        assert_eq!(secret(&b), fourth);
        assert!(b.e.rekeys.0.is_empty());
    }

    #[tokio::test]
    async fn our_own_devices_are_taken_off_at_once_each_time() {
        let (mut main, second) = two_devices("own-rekeys");
        let root = main.e.st.root.clone().unwrap();
        let (name, members) = ("ours".to_string(), vec![random()]);
        main.e.command(Command::CreateGroup { name, members });
        let g = *main.e.st.groups.keys().next().unwrap();
        let mut last = main.e.st.groups[&g].state.secret;
        for version in [3, 5] {
            main.e.own_devices_learnt(listed(&root, version, &[&main]));
            let now = main.e.st.groups[&g].state.secret;
            assert_ne!(now, last);
            last = now;
            main.e
                .own_devices_learnt(listed(&root, version + 1, &[&main, &second]));
        }
        assert!(main.e.rekeys.0.is_empty());
    }

    #[tokio::test]
    async fn a_contact_removed_is_not_written_to() {
        let mut b = Bench::new("dropped");
        let (known, unknown, device) = (random(), random(), random());
        b.has_devices(known, 1, &[device]);
        for p in [known, unknown] {
            b.writes(ConvId::Direct(p), "hello");
        }
        assert_eq!((b.waits_for(&device), b.waits_for(&unknown)), (1, 1));
        for p in [known, unknown] {
            b.e.command(Command::RemoveContact(p));
        }
        assert!(b.e.st.pending_plain.is_empty());
    }

    #[tokio::test]
    async fn a_message_for_many_devices_goes_in_parts() {
        let mut b = Bench::new("parts");
        b.online();
        b.relay_asked().await;
        for (n, parts) in [
            (MAX_RECIPIENTS, vec![MAX_RECIPIENTS]),
            (MAX_RECIPIENTS + 1, vec![1, MAX_RECIPIENTS]),
        ] {
            let to: Vec<IdentityKey> = (0..n).map(|_| random()).collect();
            b.e.enqueue(to.clone(), vec![1], None, false);
            let sent = b.envelopes().await;
            let sizes: Vec<_> = sent.iter().map(|(to, _)| to.len()).collect();
            assert_eq!(sizes.iter().sum::<usize>(), n);
            let mut sizes = sizes;
            sizes.sort_unstable();
            assert_eq!(sizes, parts);
            let all: BTreeSet<_> = sent.into_iter().flat_map(|(to, _)| to).collect();
            assert_eq!(all, to.into_iter().collect());
        }
    }

    #[tokio::test]
    async fn envelopes_that_nobody_will_open_do_not_pile_up() {
        let mut b = Bench::new("pile");
        let member = random();
        let (name, members) = ("Club".into(), vec![member]);
        b.e.command(Command::CreateGroup { name, members });
        let g = *b.e.st.groups.keys().next().unwrap();
        for _ in 0..PENDING_ENVELOPES_MAX + 1 {
            let change = GroupContent::Change {
                id: random(),
                change: Change::Delete,
            };
            b.e.group_send(g, "general", change, None);
        }
        let waiting = &b.e.st.pending_envelopes[&member];
        assert_eq!(waiting.len(), PENDING_ENVELOPES_MAX);
    }

    #[tokio::test]
    async fn an_invalid_record_teaches_nothing() {
        let mut b = Bench::new("record");
        let person = Bench::new("record-other");
        let (id, root) = (person.e.me(), person.e.st.root.as_ref().unwrap());
        let record = root.record(&person.e.st.own_devices).unwrap();
        b.e.inflight.insert(id);
        b.e.devices_answer(id, None);
        assert!(b.e.inflight.is_empty(), "to ask again");
        assert!(b.events.try_recv().is_err(), "they may join later");
        b.e.devices_answer(random(), Some(record.data.clone()));
        assert!(matches!(b.events.try_recv(), Ok(Event::Error(_))));
        assert!(b.e.st.people.is_empty());
        b.e.devices_answer(id, Some(record.data));
        assert_eq!(b.e.devices_of(&id), [person.device()]);
    }

    #[tokio::test]
    async fn only_the_main_device_publishes_the_list() {
        let (mut main, mut second) = two_devices("publish");
        for (b, times) in [(&mut main, 1), (&mut second, 0)] {
            b.online();
            let puts = |m: &ClientMsg| matches!(m, ClientMsg::PutRecord { token: None, .. });
            let sent = b.relay_asked().await;
            assert_eq!(sent.iter().filter(|m| puts(m)).count(), times);
        }
    }

    /// To the request of this number.
    type Answer = fn(u32) -> ServerMsg;

    /// What the relay answers, one after the other, and what it was asked.
    async fn answered<T>(
        answers: Vec<Answer>,
        paid: usize,
        f: impl AsyncFnOnce(Wallet) -> T,
    ) -> (T, Vec<bool>) {
        let (net, _out) = Net::fake();
        let (anon, mut asked) = Net::fake();
        let wallet = Wallet::new(Arc::new(net), Arc::new(anon), Arc::default());
        let token = Token {
            nonce: random(),
            mac: random(),
        };
        wallet.put_back(vec![token; paid]);
        let relay = async {
            let mut tokens = Vec::new();
            for answer in answers {
                let (req, token) = match asked.recv().await.unwrap() {
                    ClientMsg::PutRecord { req, token, .. } => (req, token.is_some()),
                    ClientMsg::GetRecord { req, .. } | ClientMsg::FetchBundle { req, .. } => {
                        (req, false)
                    }
                    m => panic!("{m:?}"),
                };
                tokens.push(token);
                wallet.anon.answer(req, answer(req));
            }
            tokens
        };
        let both = async { tokio::join!(f(wallet.clone()), relay) };
        // an answer nobody asks for would be waited for without end
        let limit = Duration::from_secs(600);
        tokio::time::timeout(limit, both).await.expect("asked less")
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_record_only_costs_a_token() {
        let root = Root::generate();
        let device = Device::of(&Identity::generate());
        let record = root.record(&root.sign(1, vec![device]).unwrap()).unwrap();
        let stored = |req| ServerMsg::RecordStored { req };
        let unpaid = |req| ServerMsg::Error {
            req,
            code: ErrorCode::BadToken,
        };
        let later = |req| ServerMsg::Error {
            req,
            code: ErrorCode::BadRequest,
        };
        let cases: [(Vec<Answer>, _, &[bool]); 5] = [
            (vec![stored], Ok(()), &[false]),
            (vec![unpaid, stored], Ok(()), &[false, true]),
            (
                vec![unpaid, unpaid],
                Err(ErrorCode::BadToken),
                &[false, true],
            ),
            (vec![later], Err(ErrorCode::BadRequest), &[false]),
            (
                vec![unpaid, later],
                Err(ErrorCode::BadRequest),
                &[false, true],
            ),
        ];
        for (answers, result, tokens) in cases {
            let put = async |w: Wallet| put_record(&w, record.clone(), false).await;
            assert_eq!(answered(answers, 1, put).await, (result, tokens.to_vec()));
        }
        // to a relay that does not know us
        let put = async |w: Wallet| put_record(&w, record.clone(), true).await;
        let once = answered(vec![stored], 1, put).await;
        assert_eq!(once, (Ok(()), vec![true]));
        // an answer to something else
        let put = async |w: Wallet| put_record(&w, record.clone(), false).await;
        let odd = |req| ServerMsg::Record { req, data: None };
        let (r, _) = answered(vec![odd], 0, put).await;
        assert_eq!(r, Err(ErrorCode::Internal));
    }

    /// As a relay that started again without its state does.
    #[tokio::test(start_paused = true)]
    async fn a_relay_that_refuses_our_tokens_is_asked_for_others() {
        let root = Root::generate();
        let device = Device::of(&Identity::generate());
        let record = root.record(&root.sign(1, vec![device]).unwrap()).unwrap();
        for stored in [true, false] {
            let (net, mut out) = Net::fake();
            let (anon, mut asked) = Net::fake();
            let wallet = Wallet::new(Arc::new(net), Arc::new(anon), Arc::default());
            let old = Token {
                nonce: random(),
                mac: random(),
            };
            wallet.put_back(vec![old]);
            let issuer = Issuer::generate().unwrap();
            let mut puts = 0;
            let relay = async {
                loop {
                    let (net, req, answer) = tokio::select! {
                        Some(m) = asked.recv() => match m {
                            ClientMsg::GetTokenKey { req } => {
                                let key = issuer.public();
                                (&wallet.anon, req, ServerMsg::TokenKey { req, key })
                            }
                            ClientMsg::PutRecord { req, token, .. } => {
                                puts += 1;
                                let good = token.is_some_and(|t| issuer.granted(&t));
                                let code = ErrorCode::BadToken;
                                let answer = match good && stored {
                                    true => ServerMsg::RecordStored { req },
                                    false => ServerMsg::Error { req, code },
                                };
                                (&wallet.anon, req, answer)
                            }
                            m => panic!("{m:?}"),
                        },
                        Some(ClientMsg::GetTokens { req, blinded }) = out.recv() => {
                            let Grant { evaluated, proof } = issuer.grant(&blinded).unwrap();
                            (&wallet.net, req, ServerMsg::Tokens { req, evaluated, proof })
                        }
                    };
                    net.answer(req, answer);
                }
            };
            let result = tokio::select! {
                r = put_record(&wallet, record.clone(), false) => r,
                () = relay => unreachable!(),
            };
            let expected = if stored {
                Ok(())
            } else {
                Err(ErrorCode::BadToken)
            };
            assert_eq!(
                (result, puts),
                (expected, 3),
                "without, the old one, a new one"
            );
        }
    }

    #[tokio::test]
    async fn devices_the_relay_did_not_take_are_sent_again() {
        let mut b = Bench::new("devices-again");
        let puts = async |b: &mut Bench| {
            b.e.maintenance(now_millis());
            let asked = b.relay_asked().await;
            let put = |m: &&ClientMsg| matches!(m, ClientMsg::PutRecord { .. });
            asked.iter().filter(put).count()
        };
        assert_eq!(puts(&mut b).await, 0);
        b.e.internal(Internal::DevicesNotKept);
        b.e.anon_connected = false;
        assert_eq!(puts(&mut b).await, 0, "offline");
        b.e.anon_connected = true;
        assert_eq!(puts(&mut b).await, 1);
        assert_eq!(puts(&mut b).await, 0, "once");
    }

    #[tokio::test]
    async fn a_relay_that_has_our_devices_is_not_sent_them_again() {
        let mut b = Bench::new("devices-kept");
        let puts = async |b: &mut Bench| {
            b.online();
            let asked = b.relay_asked().await;
            let put = |m: &ClientMsg| matches!(m, ClientMsg::PutRecord { .. });
            asked.iter().any(put)
        };
        assert!(puts(&mut b).await);
        let version = b.e.st.own_devices.version();
        b.e.internal(Internal::DevicesKept(version));
        assert!(!puts(&mut b).await);
        assert!(b.e.dirty, "it is known at the next start");
        let (_, since) = b.e.st.devices_kept.unwrap();
        let day = 24 * 3600 * 1000;
        assert!(b.e.devices_kept(since) && b.e.devices_kept(since + day - 1));
        assert!(!b.e.devices_kept(since + day), "it may forget it");
        assert!(!b.e.devices_kept(since - 1), "the clock went back");
        b.e.internal(Internal::DevicesKept(version - 1));
        assert!(puts(&mut b).await, "an old one");
        b.e.internal(Internal::DevicesKept(version));
        b.e.net_event(NetEvent::Connected {
            one_time_remaining: 0,
            signed_prekey: None,
            pass: None,
            max_file: MAX_FILE,
            keep_messages: 2_592_000,
            keep_files: 2_592_000,
            waking: Default::default(),
            name: String::new(),
            tcp: false,
            standing: None,
        });
        let token = Token {
            nonce: random(),
            mac: random(),
        };
        b.e.wallet.put_back(vec![token]);
        b.online();
        let asked = b.relay_asked().await;
        let paid = |m: &ClientMsg| matches!(m, ClientMsg::PutRecord { token: Some(_), .. });
        assert_eq!(asked.iter().filter(|m| paid(m)).count(), 1, "it lost all");
        assert!(b.e.devices_cost);
        b.e.internal(Internal::DevicesKept(version));
        assert!(!b.e.devices_cost);
    }

    #[tokio::test]
    async fn our_devices_go_once_both_connections_are_back() {
        let mut b = Bench::new("devices-back");
        let welcome = |kept: bool| NetEvent::Connected {
            one_time_remaining: 100,
            signed_prekey: kept.then_some([0; 32]),
            pass: None,
            max_file: MAX_FILE,
            keep_messages: 2_592_000,
            keep_files: 2_592_000,
            waking: Default::default(),
            name: String::new(),
            tcp: false,
            standing: None,
        };
        let puts = async |b: &mut Bench| {
            let asked = b.relay_asked().await;
            let put = |m: &ClientMsg| matches!(m, ClientMsg::PutRecord { .. });
            asked.iter().filter(|m| put(m)).count()
        };
        b.online();
        assert_eq!(puts(&mut b).await, 1);
        let version = b.e.st.own_devices.version();
        b.e.internal(Internal::DevicesKept(version));
        // the relay has them: the signed-in connection changes nothing
        b.e.net_event(welcome(true));
        assert_eq!(puts(&mut b).await, 0);
        // the anonymous connection came back first and could not pay
        b.e.internal(Internal::DevicesNotKept);
        b.e.net_event(welcome(true));
        assert_eq!(puts(&mut b).await, 1);
        assert!(!b.e.publish_again, "once");
        b.e.net_event(welcome(true));
        assert_eq!(puts(&mut b).await, 0);
        // or took a relay that lost everything to have them still
        let token = Token {
            nonce: random(),
            mac: random(),
        };
        b.e.wallet.put_back(vec![token]);
        b.e.net_event(welcome(false));
        assert_eq!(puts(&mut b).await, 1);
        // not over a connection that is not there
        b.e.internal(Internal::DevicesKept(version));
        b.e.anon_event(NetEvent::Offline {
            retry_in_ms: Some(0),
            reason: String::new(),
        });
        b.e.internal(Internal::DevicesNotKept);
        b.e.net_event(welcome(false));
        assert_eq!(puts(&mut b).await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_relay_lacks_is_asked_again_a_few_times() {
        // what it answers each time, and when it was asked
        let asked = async |answers: &[Option<Option<u8>>]| {
            let (start, mut at) = (tokio::time::Instant::now(), Vec::new());
            let mut answers = answers.iter();
            let ask = || {
                at.push(start.elapsed().as_secs());
                let answer = *answers.next().expect("asked once more");
                async move { answer }
            };
            (ask_again(ask).await, at)
        };
        let (nothing, gone) = (Some(None), None);
        assert_eq!(asked(&[Some(Some(7))]).await, (Some(7), vec![0]));
        assert_eq!(asked(&[gone]).await, (None, vec![0]), "no connection");
        let then = [nothing, nothing, Some(Some(7))];
        assert_eq!(asked(&then).await, (Some(7), vec![0, 1, 6]));
        let then = [nothing, gone];
        assert_eq!(asked(&then).await, (None, vec![0, 1]), "it went");
        // then it is left to maintenance
        assert_eq!(asked(&[nothing; 5]).await, (None, vec![0, 1, 6, 11, 17]));
        let last = [nothing, nothing, nothing, nothing, Some(Some(7))];
        assert_eq!(asked(&last).await.0, Some(7));
    }

    #[tokio::test(start_paused = true)]
    async fn a_record_is_read_from_the_relay() {
        let answer = async |w: Wallet| record_answer(&w.anon, &[1; 32]).await;
        let there = |req| ServerMsg::Record {
            req,
            data: Some(vec![7]),
        };
        assert_eq!(
            answered(vec![there], 0, answer).await.0,
            Some(Some(vec![7]))
        );
        let none = |req| ServerMsg::Record { req, data: None };
        assert_eq!(answered(vec![none], 0, answer).await.0, Some(None));
        let other = |req| ServerMsg::RecordStored { req };
        assert_eq!(answered(vec![other], 0, answer).await.0, None);
    }

    #[tokio::test(start_paused = true)]
    async fn keys_are_asked_of_the_relay() {
        let fetch = async |w: Wallet| {
            let keys = crate::engine::relay::fetch_bundle(&w.anon, 5, [1; 32]).await;
            keys.map(|k| k.is_some())
        };
        let there = |req| {
            let b = Bench::new("keys-asked");
            let bundle = PrekeyBundle {
                key: b.e.id.key().clone(),
                signed_prekey: b.e.st.prekeys.signed_prekey(&b.e.id),
                one_time: None,
            };
            let bundle = Some(Box::new(bundle));
            ServerMsg::Bundle { req, bundle }
        };
        assert_eq!(answered(vec![there], 0, fetch).await.0, Some(true));
        let none = |req| ServerMsg::Bundle { req, bundle: None };
        assert_eq!(answered(vec![none], 0, fetch).await.0, Some(false));
        let other = |req| ServerMsg::RecordStored { req };
        assert_eq!(answered(vec![other], 0, fetch).await.0, None);
        let get = async |w: Wallet| get_record(&w.anon, &[1; 32]).await;
        let there = |req| ServerMsg::Record {
            req,
            data: Some(vec![7]),
        };
        assert_eq!(answered(vec![there], 0, get).await.0, Some(vec![7]));
        let none = |req| ServerMsg::Record { req, data: None };
        assert_eq!(answered(vec![none], 0, get).await.0, None);
    }
}
