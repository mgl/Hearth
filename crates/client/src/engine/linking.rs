//! Adding a device to our identity, and taking one off.
//!
//! The main device shows a code ([`clos_crypto::link`]) and receives at the
//! address it gives. The new one, still a profile of nobody, writes there:
//!
//! 1. new: where it reads, keys for this exchange, and a commitment to a
//!    number of its own; main: our ID, its answer to these keys, and a number
//!    of ours;
//! 2. new: its keys, its name and its number; both show the same six digits
//!    ([`clos_crypto::link::check`]) and ask their user, who compares them;
//!    main signs the new list, and gives a copy of the profile.
//!
//! The code alone lets whoever read it answer for either device: the digits
//! tell the user, on both, that the two talk to each other and to nobody else.
//!
//! The copy goes through the relay as a file does, and where it is and what
//! opens it go under the key that the two devices share
//! ([`clos_crypto::link::CopyKey`]), which the digits cover: the new device
//! takes a copy from the device whose digits its user compared, and nobody
//! else reads it, whoever has the code. It keeps its own keys, and starts
//! again as one of ours: under another ID, which says so.

use super::*;
use crate::net;
use clos_crypto::devices::{Device, MAX_DEVICES, SignedDevices};
use clos_crypto::link::{CopyKey, GiverKey, Share, Taker, TakerKey, Way, check, commit, give};
use serde::{Deserialize, Serialize};

/// How long a code serves, and how long a new device waits for an answer.
const LINK_TIMEOUT: Duration = Duration::from_secs(600);

/// What a new device says to the one that shows the code.
#[derive(Serialize, Deserialize)]
enum Ask {
    /// `device`, that of `person` until then. `commit` holds it to the share
    /// that [`Ask::Join`] gives. What is for it alone is sealed with `key`.
    Hello {
        device: Device,
        person: IdentityKey,
        commit: [u8; 32],
        key: Box<TakerKey>,
    },
    Join {
        device: Device,
        name: String,
        share: Share,
    },
}

#[derive(Serialize, Deserialize)]
enum Answer {
    /// The ID to belong to, the share of its main device, and its answer to
    /// the key of [`Ask::Hello`].
    Root(IdentityKey, Share, Box<GiverKey>),
    Refused,
    /// The [`FileRef`] of a [`ProfileCopy`], under the [`CopyKey`] of the two
    /// devices.
    Profile(Vec<u8>),
}

/// The one device that uses a code.
struct Asker {
    device: Device,
    /// Where it reads.
    to: IdentityKey,
    /// What it committed to.
    commit: [u8; 32],
    /// Its key for this exchange, our answer, and what they give.
    key: Box<TakerKey>,
    given: Box<GiverKey>,
    copy: Arc<CopyKey>,
}

/// A code on our screen.
pub(super) struct Linking {
    code: LinkCode,
    /// Signed in as the address of the code.
    pub(super) net: Arc<Net>,
    started: Instant,
    /// Ours, for the digits to compare.
    share: Share,
    device: Option<Asker>,
    /// It asks to join, under this name.
    asks: Option<(Device, String)>,
}

/// A code typed here.
pub(super) struct Joining {
    code: LinkCode,
    name: String,
    started: Instant,
    /// Ours, for the digits to compare.
    share: Share,
    /// Ours, for what the main device gives this one alone.
    taker: Taker,
    /// The ID to belong to, and the key shared with the device that said so.
    root: Option<(IdentityKey, CopyKey)>,
    /// The user saw the same digits on both devices.
    compared: bool,
    /// The copy to take once the user has compared.
    offered: Option<FileRef>,
    /// The copy is on its way.
    copying: Option<rt::Task>,
}

impl Linking {
    pub(super) fn code(&self) -> &LinkCode {
        &self.code
    }
}

impl Engine {
    // ------------------------------------------------------ the main device

    pub(super) fn link_device(&mut self) {
        self.stop_linking();
        let Some(relay) = &self.st.relay else {
            return self.error(text!("Choose a relay first: devices meet there."));
        };
        if self.st.root.is_none() {
            return self.error(text!("Only your main device can add another."));
        }
        if self.st.own_devices.keys().count() >= MAX_DEVICES {
            return self.error(text!(
                "An identity has at most %{max} devices.",
                max = MAX_DEVICES
            ));
        }
        let code = LinkCode::generate();
        let address = match code.address() {
            Ok(a) => Arc::new(a),
            Err(e) => return self.error(text!("Could not make a code: %{error}", error = e)),
        };
        let net = Arc::new(Net::new(self.st.proxy.clone()));
        net.set_target(relay, Some(address));
        let (tx, mut rx) = mpsc::unbounded_channel();
        net::spawn(net.clone(), tx, Arc::new(|_| {}));
        let internal = self.internal_tx.clone();
        rt::spawn(async move {
            while let Some(e) = rx.recv().await {
                if let NetEvent::Msg(m) = e
                    && let ServerMsg::Deliver { id, payload, .. } = *m
                {
                    let _ = internal.send(Internal::Asked { id, payload });
                }
            }
        });
        let text = code.text().to_string();
        self.linking = Some(Linking {
            code,
            net,
            started: Instant::now(),
            share: random(),
            device: None,
            asks: None,
        });
        // a private relay knows the code before anyone can type it
        self.tell_devices();
        self.emit(Event::Linking(LinkStep::Code(text)));
    }

    /// The code serves no more. Whether one did.
    pub(super) fn stop_linking(&mut self) -> bool {
        let Some(l) = self.linking.take() else {
            return false;
        };
        rt::spawn(async move { l.net.shutdown().await });
        self.tell_devices();
        true
    }

    /// Stop linking, on either side.
    pub(super) fn cancel_linking(&mut self) {
        if let Some(l) = &self.linking
            && let Some(Asker { to, .. }) = l.device
        {
            self.answer(&l.code.clone(), to, &Answer::Refused);
        }
        if self.stop_linking() || self.joining.take().is_some() {
            self.emit(Event::Linking(LinkStep::Idle));
        }
    }

    pub(super) fn expire_linking(&mut self) {
        let old = |t: &Instant| t.elapsed() > LINK_TIMEOUT;
        let linking = self.linking.as_ref().map(|l| &l.started);
        let joining = self.joining.as_ref().filter(|j| j.copying.is_none());
        if linking.is_some_and(old) || joining.map(|j| &j.started).is_some_and(old) {
            self.error(text!("The code has expired."));
            self.cancel_linking();
        }
    }

    fn answer(&mut self, code: &LinkCode, device: IdentityKey, a: &Answer) {
        if let Ok(plain) = encode(a) {
            let sealed = code.seal(Way::Answer, &plain);
            self.enqueue(vec![device], sealed, None, false);
        }
    }

    /// Something arrived at the address of the code.
    pub(super) fn asked(&mut self, id: u64, payload: &[u8]) {
        let me = self.me();
        let Some(l) = &mut self.linking else { return };
        l.net.send(ClientMsg::Ack { ids: vec![id] });
        let Ok(plain) = l.code.open(Way::Ask, payload) else {
            return;
        };
        match decode(&plain) {
            // a commitment that could change would be none, and so would
            // keys: the first Hello is the one, and is answered the same
            Ok(Ask::Hello {
                device,
                person,
                commit,
                key,
            }) => {
                let asker = match &l.device {
                    Some(a) if (&a.device, &a.commit, &a.key) == (&device, &commit, &key) => a,
                    Some(_) => return,
                    None => {
                        // keys that are none: as if nothing had been said
                        let Ok((given, copy)) = give(&key) else {
                            return;
                        };
                        l.device.insert(Asker {
                            to: device.id(&person),
                            device,
                            commit,
                            key,
                            given: Box::new(given),
                            copy: Arc::new(copy),
                        })
                    }
                };
                let (to, root) = (asker.to, Answer::Root(me, l.share, asker.given.clone()));
                let code = l.code.clone();
                self.answer(&code, to, &root);
            }
            Ok(Ask::Join {
                device,
                name,
                share,
            }) => {
                let same = |a: &&Asker| (&a.device, a.commit) == (&device, commit(&share));
                let Some(a) = l.device.as_ref().filter(same) else {
                    return;
                };
                let name = device_name(&name);
                let check = check(&me, &device, &share, &l.share, &a.key, &a.given);
                l.asks = Some((device, name.clone()));
                self.emit(Event::Linking(LinkStep::Confirm { name, check }));
            }
            _ => {}
        }
    }

    /// The user saw the same digits on both devices: the main one takes the
    /// device that asks, the new one the copy.
    pub(super) fn confirm_device(&mut self) {
        if self.joining.is_some() {
            return self.compared();
        }
        let asks = self.linking.as_mut().and_then(|l| l.asks.take());
        let Some((device, name)) = asks else { return };
        let linking = self.linking.as_ref().unwrap();
        let (code, Some(asker)) = (linking.code.clone(), &linking.device) else {
            return;
        };
        let (key, to, seal) = (device.id(&self.me()), asker.to, asker.copy.clone());
        self.stop_linking();
        let mut all = self.st.own_devices.devices().to_vec();
        all.push(device);
        self.st.device_names.insert(key, name);
        if !self.sign_devices(all) {
            self.answer(&code, to, &Answer::Refused);
            return self.emit(Event::Linking(LinkStep::Idle));
        }
        self.emit(Event::Linking(LinkStep::Copying));
        let copy = self.st.copy();
        let (wallet, tx) = (self.wallet.clone(), self.internal_tx.clone());
        let events = self.events.clone();
        rt::spawn(async move {
            let result = transfer::give(&wallet, copy, events).await;
            let _ = tx.send(Internal::CopyGiven {
                key,
                to,
                code,
                seal,
                result,
            });
        });
    }

    pub(super) fn copy_given(
        &mut self,
        key: IdentityKey,
        to: IdentityKey,
        code: &LinkCode,
        seal: &CopyKey,
        result: Result<FileRef, Text>,
    ) {
        // for the device whose digits the user compared, and no other
        let sealed = result.and_then(|file| {
            let plain = encode(&file).map_err(|e| Text::from(e.to_string()))?;
            Ok(seal.seal(&plain))
        });
        match sealed {
            Ok(sealed) => self.answer(code, to, &Answer::Profile(sealed)),
            Err(e) => {
                self.answer(code, to, &Answer::Refused);
                self.error(text!(
                    "The new device could not be added: %{error}",
                    error = e
                ));
                self.remove_device(key);
            }
        }
        self.emit(Event::Linking(LinkStep::Idle));
    }

    pub(super) fn remove_device(&mut self, key: IdentityKey) {
        if key == self.id.public {
            return self.error(text!("Your main device cannot be removed."));
        }
        let me = self.me();
        let mut all = self.st.own_devices.devices().to_vec();
        let before = all.len();
        all.retain(|d| d.id(&me) != key);
        if all.len() < before {
            self.st.device_names.remove(&key);
            self.sign_devices(all);
        }
    }

    /// Our devices are now `all`: sign it and tell everyone.
    fn sign_devices(&mut self, all: Vec<Device>) -> bool {
        let Some(root) = &self.st.root else {
            self.error(text!("Only your main device can do that."));
            return false;
        };
        // later than any other, even one signed since a backup
        let version = now_millis().max(self.st.own_devices.version() + 1);
        match root.sign(version, all) {
            Ok(list) => {
                self.own_devices_changed(list);
                self.tell_own(&Own::Names(self.st.device_names.clone()));
                self.publish_devices();
                for p in self.known_people() {
                    self.send_direct(p, DirectContent::Devices, None);
                }
                true
            }
            Err(e) => {
                self.error(text!(
                    "Could not sign the list of your devices: %{error}",
                    error = e
                ));
                false
            }
        }
    }

    // --------------------------------------------------------- every device

    /// Take `list`, signed by our main device, unless we know a later one.
    pub(super) fn own_devices_learnt(&mut self, list: SignedDevices) {
        if list.version() > self.st.own_devices.version() && list.verify(&self.me()).is_ok() {
            self.own_devices_changed(list);
        }
    }

    fn own_devices_changed(&mut self, list: SignedDevices) {
        let there: Vec<_> = list.keys().collect();
        let gone = |d: &IdentityKey| !there.contains(d);
        let gone: Vec<_> = self.st.own_devices.keys().filter(gone).collect();
        self.st.own_devices = list;
        self.dirty = true;
        if gone.contains(&self.id.public) {
            return self.removed();
        }
        let ours: Vec<_> = there.into_iter().filter(|d| *d != self.id.public).collect();
        if self.st.root.is_some() {
            // those that leave are told too
            for d in ours.iter().chain(&gone) {
                self.send_to_device(*d, DirectContent::Devices, None);
            }
        }
        if !gone.is_empty() {
            let me = self.me();
            self.devices_left(&me, &gone);
        }
        self.tell_devices();
        self.emit(Event::OwnDevices(self.own_devices()));
    }

    /// The main device took this one off the list. What it has stays.
    fn removed(&mut self) {
        self.leave_call();
        self.st.removed = true;
        self.net.clear_target();
        self.anon.clear_target();
        self.emit(Event::Removed);
    }

    pub(super) fn own_devices(&self) -> Vec<DeviceView> {
        let all = self.st.own_devices.keys().enumerate();
        all.map(|(i, key)| DeviceView {
            key,
            name: self.st.device_names.get(&key).cloned().unwrap_or_default(),
            // it made the list, and new ones go after it
            main: i == 0,
            this: key == self.id.public,
        })
        .collect()
    }

    // ------------------------------------------------------- the new device

    pub(super) fn join_identity(&mut self, code: &str, name: String) {
        if !self.st.is_new() {
            return self.error(text!(
                "Only a new profile can join another: this one has contacts."
            ));
        }
        if self.st.relay.is_none() {
            return self.error(text!("Choose the relay of your other device first."));
        }
        let Some(code) = LinkCode::parse(code) else {
            return self.error(text!("This is not a code: check what you typed."));
        };
        // its digits were shown here once: typed again, it would give whoever
        // answers for the other device one more try at the same digits
        self.compared_codes
            .retain(|(_, at)| at.elapsed() <= LINK_TIMEOUT);
        if self.compared_codes.iter().any(|(c, _)| *c == code) {
            return self.error(text!(
                "This code was already used here: show a new one on your other device."
            ));
        }
        let share = random();
        self.joining = Some(Joining {
            code,
            name,
            started: Instant::now(),
            share,
            taker: Taker::generate(),
            root: None,
            compared: false,
            offered: None,
            copying: None,
        });
        if let Some(ticket) = self.ticket() {
            self.net.knock(ClientMsg::Vouched { ticket });
        }
        self.emit(Event::Linking(LinkStep::Waiting));
        let (device, person) = (Device::of(&self.id), self.me());
        let key = self.joining.as_ref().map(|j| Box::new(j.taker.public()));
        self.ask(&Ask::Hello {
            device,
            person,
            commit: commit(&share),
            key: key.expect("set above"),
        });
    }

    /// What has a private relay let this device in, for the code typed here.
    pub(super) fn ticket(&self) -> Option<[u8; 32]> {
        self.joining.as_ref().map(|j| *j.code.ticket())
    }

    fn ask(&mut self, a: &Ask) {
        let Some(j) = &self.joining else { return };
        if let (Ok(address), Ok(plain)) = (j.code.address(), encode(a)) {
            let sealed = j.code.seal(Way::Ask, &plain);
            self.enqueue(vec![address.public], sealed, None, true);
        }
    }

    /// Whether `payload` is an answer to the code typed here.
    pub(super) fn answered(&mut self, payload: &[u8]) -> bool {
        let Some(j) = &mut self.joining else {
            return false;
        };
        let Ok(plain) = j.code.open(Way::Answer, payload) else {
            return false;
        };
        match decode(&plain) {
            Ok(Answer::Root(root, main, given)) if j.root.is_none() => {
                // an answer that gives no key is none
                let Ok(key) = j.taker.key(&given) else {
                    return true;
                };
                j.root = Some((root, key));
                self.compared_codes.push((j.code.clone(), Instant::now()));
                let (device, name, share) = (Device::of(&self.id), j.name.clone(), j.share);
                let check = check(&root, &device, &share, &main, &j.taker.public(), &given);
                self.ask(&Ask::Join {
                    device,
                    name,
                    share,
                });
                self.emit(Event::Linking(LinkStep::Compare { check }));
            }
            Ok(Answer::Profile(sealed)) if j.offered.is_none() => {
                // only the device that showed the same digits can seal one
                let key = j.root.as_ref().map(|(_, key)| key);
                let opened = key.and_then(|k| k.open(&sealed).ok());
                let Some(file) = opened.and_then(|f| decode::<FileRef>(&f).ok()) else {
                    return true;
                };
                j.offered = Some(file);
                self.take_copy();
            }
            Ok(Answer::Refused) => {
                self.error(text!("Your other device did not accept this one."));
                self.cancel_linking();
            }
            _ => {}
        }
        true
    }

    /// The user of the new device saw the same digits on the main one.
    fn compared(&mut self) {
        let Some(j) = self.joining.as_mut().filter(|j| j.root.is_some()) else {
            return;
        };
        if !std::mem::replace(&mut j.compared, true) && j.offered.is_none() {
            self.emit(Event::Linking(LinkStep::Waiting));
        }
        self.take_copy();
    }

    /// Fetch the copy that the main device offers, once the user has compared
    /// the digits: before that, anybody who knows the code could offer one.
    fn take_copy(&mut self) {
        let Some(j) = self.joining.as_mut().filter(|j| j.compared) else {
            return;
        };
        let (None, Some(file)) = (&j.copying, j.offered.clone()) else {
            return;
        };
        let (net, tx) = (self.anon.clone(), self.internal_tx.clone());
        let events = self.events.clone();
        j.copying = Some(rt::spawn(async move {
            let copy = transfer::take(&net, &file, events).await;
            let _ = tx.send(Internal::CopyTaken(copy));
        }));
        self.emit(Event::Linking(LinkStep::Copying));
    }

    /// Take the profile of our main device in place of this one, which then
    /// has to stop: [`Engine::run`] sees that `joined` is set.
    pub(super) fn copy_taken(&mut self, copy: Result<Vec<u8>, Text>) {
        let joining = self.joining.as_ref().filter(|j| j.compared);
        let Some(root) = joining.and_then(|j| j.root.as_ref().map(|(root, _)| *root)) else {
            return;
        };
        let device = self.id.owned(&root).public;
        let ours = |c: &ProfileCopy| {
            let list = c.own_devices.verify(&root);
            c.me == root && list.is_ok_and(|l| l.keys().contains(&device))
        };
        let copy = copy.and_then(|c| {
            let copy = decode::<ProfileCopy>(&c).ok().filter(ours);
            copy.ok_or_else(|| "it is damaged.".to_string().into())
        });
        match copy {
            Ok(c) if self.st.is_new() => {
                self.st.take_copy(c);
                self.joining = None;
                self.dirty = true;
                self.joined = true;
            }
            Ok(_) => {
                self.error(text!(
                    "This profile has contacts since: it cannot join another."
                ));
                self.cancel_linking();
            }
            Err(e) => {
                self.error(text!("Could not copy your profile: %{error}", error = e));
                self.cancel_linking();
            }
        }
    }
}

fn device_name(name: &str) -> String {
    clean_name(name)
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::super::devices::tests::{listed, two_devices};
    use super::*;

    fn on_a_relay(what: &str) -> Bench {
        let mut b = Bench::new(what);
        let (addr, pins) = ("127.0.0.1:1".into(), vec![]);
        b.e.st.relay = Some(Relay { addr, pins });
        b
    }

    impl Bench {
        fn events(&self) -> Vec<Event> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }

        fn steps(&self) -> Vec<LinkStep> {
            let step = |e| match e {
                Event::Linking(s) => Some(s),
                _ => None,
            };
            self.events().into_iter().filter_map(step).collect()
        }

        fn fails(&mut self, c: Command) -> bool {
            self.e.command(c);
            let events = self.events();
            events.iter().any(|e| matches!(e, Event::Error(_)))
        }

        fn code(&mut self) -> String {
            self.e.command(Command::LinkDevice);
            match &self.steps()[..] {
                [.., LinkStep::Code(c)] => c.clone(),
                s => panic!("{s:?}"),
            }
        }

        fn joins(&mut self, code: &str) {
            let (code, name) = (code.into(), "  Phone\n".into());
            self.e.command(Command::JoinIdentity { code, name });
        }

        /// What it sends arrives at the address of the code of `main`.
        async fn asks(&mut self, main: &mut Self) {
            for (_, envelope) in self.envelopes().await {
                main.e.asked(1, &envelope.payload);
            }
        }

        async fn answers(&mut self, new: &mut Self) {
            for (_, envelope) in self.envelopes().await {
                new.gets(&envelope);
            }
        }
    }

    /// The ID of `new` as a device of `main`.
    fn joined(main: &Bench, new: &Bench) -> IdentityKey {
        new.e.id.owned(&main.e.me()).public
    }

    /// `new` typed the code of `main`, and both show the same digits and
    /// wait for their user.
    async fn asking(what: &str) -> (Bench, Bench, LinkCode) {
        let mut main = on_a_relay(&format!("{what}-main"));
        let mut new = on_a_relay(&format!("{what}-new"));
        let code = main.code();
        new.joins(&code);
        assert_eq!(new.steps(), [LinkStep::Waiting]);
        new.asks(&mut main).await;
        assert_eq!(main.steps(), [], "nothing to compare yet");
        main.answers(&mut new).await;
        let [LinkStep::Compare { check }] = &new.steps()[..] else {
            panic!("no digits");
        };
        new.asks(&mut main).await;
        let (name, check) = ("Phone".into(), check.clone());
        assert_eq!(main.steps(), [LinkStep::Confirm { name, check }]);
        (main, new, LinkCode::parse(&code).unwrap())
    }

    fn a_file() -> FileRef {
        FileRef {
            parts: vec![Part {
                blob: random(),
                key: random(),
            }],
            size: 1,
            name: String::new(),
            mime: String::new(),
            dims: None,
            duration_ms: None,
        }
    }

    /// A new device that typed `code`, to which someone who knows the code
    /// gave `root` as the ID to join, and the key they then share.
    fn told(what: &str, code: &LinkCode, root: IdentityKey) -> (Bench, CopyKey) {
        let mut new = on_a_relay(what);
        new.joins(&code.text());
        let (given, key) = new.given();
        new.is_answered(code, &Answer::Root(root, random(), given));
        (new, key)
    }

    /// `file`, as the device that has `key` gives it.
    fn profile(key: &CopyKey, file: &FileRef) -> Answer {
        Answer::Profile(key.seal(&encode(file).unwrap()))
    }

    impl Bench {
        /// An answer to the keys of this new device, and what it gives.
        fn given(&self) -> (Box<GiverKey>, CopyKey) {
            let taker = &self.e.joining.as_ref().unwrap().taker;
            let (given, key) = give(&taker.public()).unwrap();
            (Box::new(given), key)
        }

        /// The key that this main device shares with the one that asks.
        fn shared(&self) -> Arc<CopyKey> {
            let linking = self.e.linking.as_ref().unwrap();
            linking.device.as_ref().unwrap().copy.clone()
        }

        /// The steps that `a` makes, sealed with `code`.
        fn is_answered(&mut self, code: &LinkCode, a: &Answer) -> Vec<LinkStep> {
            self.events();
            let sealed = code.seal(Way::Answer, &encode(a).unwrap());
            assert!(self.e.answered(&sealed));
            self.steps()
        }
    }

    #[tokio::test]
    async fn a_new_device_takes_the_profile_and_keeps_its_keys() {
        let (mut main, mut new, code) = asking("take").await;
        let friend = random();
        main.e.ensure_contact(friend, true);
        let before = now_millis();
        let shared = main.shared();
        main.e.command(Command::ConfirmDevice);
        assert!(main.e.linking.is_none(), "it serves once");
        let device = joined(&main, &new);
        let shown: Vec<_> = main
            .e
            .own_devices()
            .into_iter()
            .map(|d| (d.key, d.name, d.main, d.this))
            .collect();
        assert_eq!(
            shown,
            [
                (main.device(), String::new(), true, true),
                (device, "Phone".into(), false, false)
            ]
        );
        assert!(main.e.st.own_devices.version() >= before);
        assert_eq!(main.e.st.list_sent.len(), 0, "no session with either yet");
        assert_eq!(main.waits_for(&friend), 1, "told of it");
        assert_eq!(main.waits_for(&device), 2, "the list, and names");

        let copy = main.e.st.copy();
        main.events();
        let file = a_file();
        main.e
            .copy_given(device, new.device(), &code, &shared, Ok(file.clone()));
        assert_eq!(main.steps(), [LinkStep::Idle]);
        new.events();
        main.answers(&mut new).await;
        assert_eq!(new.steps(), [], "its user has not compared the digits");
        assert_eq!(new.e.joining.as_ref().unwrap().offered, Some(file));
        new.e.command(Command::ConfirmDevice);
        assert_eq!(new.steps(), [LinkStep::Copying]);
        new.e.command(Command::ConfirmDevice);
        assert_eq!(new.steps(), [], "once");

        new.e.dirty = false;
        new.e.copy_taken(Ok(copy));
        assert!(new.e.joined && new.e.dirty && new.e.joining.is_none());
        assert_eq!(new.e.me(), main.e.me());
        let kept = Identity::from_secret(&new.e.st.identity).unwrap();
        assert_eq!(kept.public, device);
        assert!(new.e.st.root.is_none() && new.e.st.trusts(&friend));
        assert!(new.e.st.relay.is_some());
    }

    #[tokio::test]
    async fn a_profile_that_is_not_the_one_asked_for_is_not_taken() {
        let (main, mut new, _) = asking("damaged").await;
        new.e.command(Command::ConfirmDevice);
        assert_eq!(new.steps(), [LinkStep::Waiting]);
        // the list in it does not have the new device
        new.e.copy_taken(Ok(main.e.st.copy()));
        assert!(!new.e.joined);
        assert_eq!(new.steps(), [LinkStep::Idle]);

        let (main, mut new, _) = asking("other").await;
        let other = Bench::new("other-copy");
        for copy in [
            Ok(other.e.st.copy()),
            Ok(vec![1]),
            Err("gone".to_string().into()),
        ] {
            let root = Some(main.e.me());
            let code = LinkCode::generate();
            let taker = Taker::generate();
            let key = give(&taker.public()).unwrap().1;
            new.e.joining = Some(Joining {
                code,
                name: String::new(),
                started: Instant::now(),
                share: random(),
                taker,
                root: root.map(|root| (root, key)),
                compared: true,
                offered: None,
                copying: None,
            });
            new.e.copy_taken(copy);
            assert!(!new.e.joined && new.e.joining.is_none());
        }
        // nor when nobody asked
        new.events();
        new.e.copy_taken(Ok(main.e.st.copy()));
        assert!(new.events().is_empty());
    }

    #[tokio::test]
    async fn answers_count_once_and_in_order() {
        let mut new = on_a_relay("order-new");
        let code = LinkCode::generate();
        let hears = |new: &mut Bench, a: Answer| new.is_answered(&code, &a);
        let file = a_file();
        new.joins(&code.text());
        assert_eq!(new.steps(), [LinkStep::Waiting]);
        let (given, key) = new.given();
        assert_eq!(hears(&mut new, profile(&key, &file)), [], "whose?");
        assert!(new.e.joining.as_ref().unwrap().offered.is_none());
        new.e.command(Command::ConfirmDevice);
        assert_eq!(new.steps(), [], "nothing to compare yet");
        assert!(!new.e.joining.as_ref().unwrap().compared);
        let (root, share): (IdentityKey, Share) = (random(), random());
        let (device, own) = (Device::of(&new.e.id), new.e.joining.as_ref().unwrap().share);
        let taker = new.e.joining.as_ref().unwrap().taker.public();
        let check = check(&root, &device, &own, &share, &taker, &given);
        let first = hears(&mut new, Answer::Root(root, share, given));
        assert_eq!(first, [LinkStep::Compare { check }]);
        let other = new.given().0;
        assert_eq!(hears(&mut new, Answer::Root(random(), random(), other)), []);
        let joined = new.e.joining.as_ref().unwrap().root.as_ref();
        assert_eq!(joined.map(|(root, _)| *root), Some(root));
        for said in [vec![LinkStep::Waiting], vec![]] {
            new.e.command(Command::ConfirmDevice);
            assert_eq!(new.steps(), said);
        }
        let copying = hears(&mut new, profile(&key, &file));
        assert_eq!(copying, [LinkStep::Copying]);
        assert_eq!(hears(&mut new, profile(&key, &file)), [], "already");
    }

    #[tokio::test]
    async fn a_copy_is_not_taken_before_the_user_has_compared_the_digits() {
        // someone who read the code answers before the main device does
        let code = LinkCode::generate();
        let mut thief = Bench::new("compare-thief");
        let (mut new, key) = told("compare-new", &code, thief.e.me());
        let mut all = thief.e.st.own_devices.devices().to_vec();
        all.push(Device::of(&new.e.id));
        assert!(thief.e.sign_devices(all));
        let file = a_file();
        for offered in [file.clone(), a_file()] {
            assert_eq!(new.is_answered(&code, &profile(&key, &offered)), []);
            let joining = new.e.joining.as_ref().unwrap();
            assert!(joining.copying.is_none());
            assert_eq!(joining.offered.as_ref(), Some(&file), "the first one");
        }
        // even one that came without being fetched
        new.e.copy_taken(Ok(thief.e.st.copy()));
        assert!(!new.e.joined && new.e.joining.is_some());
        assert_eq!(new.steps(), []);
        // it is the user who says that the digits are the same
        new.e.command(Command::ConfirmDevice);
        assert_eq!(new.steps(), [LinkStep::Copying]);
        new.e.copy_taken(Ok(thief.e.st.copy()));
        assert!(new.e.joined);
    }

    #[tokio::test]
    async fn the_digits_differ_when_someone_stands_between_the_devices() {
        let mut main = on_a_relay("between-main");
        let code = LinkCode::parse(&main.code()).unwrap();
        // the thief says hello first, then tells the new device its own ID
        let mut thief = on_a_relay("between-thief");
        thief.joins(&code.text());
        thief.asks(&mut main).await;
        main.answers(&mut thief).await;
        let [.., LinkStep::Compare { check: thiefs }] = &thief.steps()[..] else {
            panic!("no digits");
        };
        thief.asks(&mut main).await;
        let [LinkStep::Confirm { check: mains, .. }] = &main.steps()[..] else {
            panic!("no digits");
        };
        assert_eq!(mains, thiefs);
        let mut new = on_a_relay("between-new");
        new.joins(&code.text());
        let share = main.e.linking.as_ref().unwrap().share;
        let given = new.given().0;
        let shown = new.is_answered(&code, &Answer::Root(thief.e.me(), share, given));
        let [LinkStep::Compare { check: news }] = &shown[..] else {
            panic!("no digits");
        };
        assert_ne!(news, mains);
        // the user stops there
        new.e.command(Command::CancelLinking);
        assert_eq!(new.steps(), [LinkStep::Idle]);
        new.e.command(Command::ConfirmDevice);
        assert!(new.e.joining.is_none() && new.steps().is_empty());
    }

    #[tokio::test]
    async fn a_device_is_held_to_the_number_it_committed_to() {
        let mut main = on_a_relay("held-main");
        let code = LinkCode::parse(&main.code()).unwrap();
        let new = on_a_relay("held-new");
        let (device, person) = (Device::of(&new.e.id), new.e.me());
        let key = Box::new(Taker::generate().public());
        let says = |main: &mut Bench, a: Ask| {
            main.e.asked(1, &code.seal(Way::Ask, &encode(&a).unwrap()));
            main.steps()
        };
        let hello = |share: &Share| Ask::Hello {
            device: device.clone(),
            person,
            commit: commit(share),
            key: key.clone(),
        };
        let join = |share: Share| Ask::Join {
            device: device.clone(),
            name: "x".into(),
            share,
        };
        let (share, other): (Share, Share) = (random(), random());
        says(&mut main, hello(&share));
        let ours = main.e.linking.as_ref().unwrap().share;
        assert_eq!(main.envelopes().await.len(), 1, "our share");
        // it knows ours now: another number would let it choose the digits
        says(&mut main, hello(&other));
        assert_eq!(main.envelopes().await.len(), 0);
        // and other keys would be those of someone else
        let mut others = hello(&share);
        if let Ask::Hello { key, .. } = &mut others {
            **key = Taker::generate().public();
        }
        says(&mut main, others);
        assert_eq!(main.envelopes().await.len(), 0);
        let kept = main.e.linking.as_ref().unwrap().device.as_ref().unwrap();
        assert!(kept.key == key);
        assert_eq!(says(&mut main, join(other)), []);
        says(&mut main, hello(&share));
        assert_eq!(main.envelopes().await.len(), 1, "said again");
        let given = main.e.linking.as_ref().unwrap().device.as_ref().unwrap();
        let check = check(&main.e.me(), &device, &share, &ours, &key, &given.given);
        let name = "x".into();
        assert_eq!(
            says(&mut main, join(share)),
            [LinkStep::Confirm { name, check }]
        );
    }

    /// `key` with the point that gives everyone the same secret.
    fn weak<T: Serialize + for<'a> Deserialize<'a>>(key: &T) -> Box<T> {
        let mut bytes = encode(key).unwrap();
        bytes[..32].fill(0);
        Box::new(decode(&bytes).unwrap())
    }

    #[tokio::test]
    async fn keys_that_give_no_secret_are_not_answered() {
        let mut main = on_a_relay("weak-main");
        let code = LinkCode::parse(&main.code()).unwrap();
        let mut new = on_a_relay("weak-new");
        new.joins(&code.text());
        let taker = new.e.joining.as_ref().unwrap().taker.public();
        let hello = Ask::Hello {
            device: Device::of(&new.e.id),
            person: new.e.me(),
            commit: commit(&random()),
            key: weak(&taker),
        };
        main.e
            .asked(1, &code.seal(Way::Ask, &encode(&hello).unwrap()));
        assert_eq!(main.envelopes().await.len(), 0);
        assert!(main.e.linking.as_ref().unwrap().device.is_none());
        // the new device waits for an answer that gives one
        let given = new.given().0;
        let root = Answer::Root(random(), random(), weak(&*given));
        assert_eq!(new.is_answered(&code, &root), []);
        assert!(new.e.joining.as_ref().unwrap().root.is_none());
        let shown = new.is_answered(&code, &Answer::Root(random(), random(), given));
        assert!(matches!(shown[..], [LinkStep::Compare { .. }]));
    }

    #[tokio::test]
    async fn a_copy_is_taken_only_from_the_device_whose_digits_were_compared() {
        let (mut main, mut new, code) = asking("only").await;
        let shared = main.shared();
        main.e.command(Command::ConfirmDevice);
        new.e.command(Command::ConfirmDevice);
        new.events();
        // someone else has the code, and answered the same keys
        let file = a_file();
        let theirs = new.given().1;
        let plain = Answer::Profile(encode(&file).unwrap());
        for offered in [plain, profile(&theirs, &file)] {
            assert_eq!(new.is_answered(&code, &offered), []);
            let joining = new.e.joining.as_ref().unwrap();
            assert!(joining.offered.is_none() && joining.copying.is_none());
        }
        // what the main device gives says where the copy is to the new one only
        let (device, to) = (joined(&main, &new), new.device());
        main.e
            .copy_given(device, to, &code, &shared, Ok(file.clone()));
        let given = main.envelopes().await;
        let [(_, envelope)] = &given[..] else {
            panic!("one answer");
        };
        let opened = code.open(Way::Answer, &envelope.payload).unwrap();
        let Ok(Answer::Profile(sealed)) = decode(&opened) else {
            panic!("no profile");
        };
        assert!(decode::<FileRef>(&sealed).is_err() && theirs.open(&sealed).is_err());
        let key = file.parts[0].key;
        assert!(!sealed.windows(key.len()).any(|w| w == key));
        assert_eq!(
            new.is_answered(&code, &Answer::Profile(sealed)),
            [LinkStep::Copying]
        );
        assert_eq!(new.e.joining.as_ref().unwrap().offered, Some(file));
    }

    #[tokio::test]
    async fn a_code_shows_its_digits_once_on_a_new_device() {
        let code = LinkCode::generate();
        let mut new = on_a_relay("once-new");
        // no answer yet: the user may type it again
        for _ in 0..2 {
            new.joins(&code.text());
            assert_eq!(new.steps(), [LinkStep::Waiting]);
            new.e.command(Command::CancelLinking);
            new.events();
        }
        new.joins(&code.text());
        new.events();
        let given = new.given().0;
        let shown = new.is_answered(&code, &Answer::Root(random(), random(), given));
        assert!(matches!(shown[..], [LinkStep::Compare { .. }]));
        // the digits differ: the user stops, and types the same code
        new.e.command(Command::CancelLinking);
        new.events();
        let (typed, name) = (code.text().to_string(), String::new());
        assert!(new.fails(Command::JoinIdentity { code: typed, name }));
        assert!(new.e.joining.is_none());
        // another code is fine, and so is this one when it can serve no more
        let other = LinkCode::generate();
        new.joins(&other.text());
        assert_eq!(new.steps(), [LinkStep::Waiting]);
        new.e.command(Command::CancelLinking);
        new.events();
        let fresh = Instant::now().checked_sub(LINK_TIMEOUT).unwrap() + Duration::from_secs(60);
        new.e.compared_codes[0].1 = fresh;
        assert!(new.fails(Command::JoinIdentity {
            code: code.text().to_string(),
            name: String::new(),
        }));
        let long_ago = fresh.checked_sub(Duration::from_secs(61)).unwrap();
        new.e.compared_codes[0].1 = long_ago;
        new.joins(&code.text());
        assert_eq!(new.steps(), [LinkStep::Waiting]);
        assert!(new.e.compared_codes.is_empty());
    }

    #[tokio::test]
    async fn a_profile_with_contacts_since_is_kept() {
        let (mut main, mut new, _) = asking("since").await;
        main.e.command(Command::ConfirmDevice);
        new.e.command(Command::ConfirmDevice);
        let (friend, id) = (random(), new.e.me());
        new.e.ensure_contact(friend, true);
        new.e.copy_taken(Ok(main.e.st.copy()));
        assert!(!new.e.joined && new.e.joining.is_none());
        assert!(new.e.me() == id && new.e.st.trusts(&friend));
    }

    #[tokio::test]
    async fn a_code_serves_one_device() {
        let mut main = on_a_relay("one-main");
        let code = main.code();
        let mut first = on_a_relay("one-first");
        let mut second = on_a_relay("one-second");
        for b in [&mut first, &mut second] {
            b.joins(&code);
            b.asks(&mut main).await;
        }
        let to: Vec<_> = main.envelopes().await.into_iter().map(|e| e.0).collect();
        assert_eq!(to, [[first.device()]]);
        // it knows our ID, by other means
        let join = |b: &Bench| Ask::Join {
            device: Device::of(&b.e.id),
            name: "x".into(),
            share: b.e.joining.as_ref().unwrap().share,
        };
        let ask = join(&second);
        second.e.ask(&ask);
        second.asks(&mut main).await;
        assert_eq!(main.steps(), [], "not the one");
        main.e.asked(1, b"noise");
        main.e.command(Command::ConfirmDevice);
        assert_eq!(main.e.st.own_devices.keys().count(), 1, "nobody asked");
        assert!(main.e.linking.is_some());
        let ask = join(&first);
        first.e.ask(&ask);
        first.asks(&mut main).await;
        assert_eq!(main.steps().len(), 1);
    }

    #[tokio::test]
    async fn a_device_refused_is_told() {
        let (mut main, mut new, code) = asking("refused").await;
        main.e.command(Command::CancelLinking);
        assert_eq!(main.steps(), [LinkStep::Idle]);
        main.answers(&mut new).await;
        assert_eq!(new.steps(), [LinkStep::Idle]);
        assert!(new.e.joining.is_none());
        main.e.command(Command::ConfirmDevice);
        assert_eq!(main.e.st.own_devices.keys().count(), 1);
        main.e.command(Command::CancelLinking);
        assert_eq!(main.steps(), [], "nothing to stop");
        // the code is over with the exchange that it served
        new.joins(&code.text());
        new.asks(&mut main).await;
        assert_eq!(main.envelopes().await.len(), 0);
        assert!(main.e.linking.is_none() && main.steps().is_empty());
    }

    #[tokio::test]
    async fn a_device_whose_copy_fails_is_not_kept() {
        let (mut main, mut new, code) = asking("fails").await;
        let shared = main.shared();
        main.e.command(Command::ConfirmDevice);
        let version = main.e.st.own_devices.version();
        let full = Err("full".to_string().into());
        let (device, to) = (joined(&main, &new), new.device());
        main.e.copy_given(device, to, &code, &shared, full);
        assert_eq!(main.e.own_devices().len(), 1);
        assert!(main.e.st.own_devices.version() > version);
        assert!(main.e.st.device_names.is_empty());
        main.answers(&mut new).await;
        assert!(new.e.joining.is_none());
    }

    #[tokio::test]
    async fn a_code_expires() {
        let (mut main, mut new, _) = asking("expires").await;
        let long_ago = Instant::now().checked_sub(LINK_TIMEOUT).unwrap();
        for b in [&mut main, &mut new] {
            b.e.maintenance(now_millis());
            assert_eq!(b.steps(), []);
        }
        main.e.linking.as_mut().unwrap().started = long_ago;
        let joining = new.e.joining.as_mut().unwrap();
        joining.started = long_ago;
        joining.copying = Some(rt::spawn(async {}));
        for b in [&mut main, &mut new] {
            b.e.maintenance(now_millis());
        }
        assert_eq!(main.steps(), [LinkStep::Idle]);
        assert_eq!(new.steps(), [], "the copy has its own limits");
        new.e.joining.as_mut().unwrap().copying = None;
        new.e.maintenance(now_millis());
        assert_eq!(new.steps(), [LinkStep::Idle]);
    }

    #[tokio::test]
    async fn what_cannot_be_linked_is_refused() {
        let mut b = Bench::new("cannot");
        let code = LinkCode::generate().text().to_string();
        let join = |code: &str| Command::JoinIdentity {
            code: code.into(),
            name: String::new(),
        };
        assert!(
            b.fails(Command::LinkDevice) && b.fails(join(&code)),
            "no relay"
        );
        let relay = on_a_relay("cannot-relay").e.st.relay.clone();
        b.e.st.relay = relay.clone();
        assert!(b.fails(join("ABCDE")));
        assert!(!b.fails(join(&code)));
        b.e.ensure_contact(random(), true);
        assert!(b.fails(join(&code)), "in use");

        let (mut main, mut second) = two_devices("cannot");
        second.e.st.relay = relay.clone();
        main.e.st.relay = relay;
        let own = main.device();
        assert!(second.fails(Command::LinkDevice), "not the main one");
        assert!(second.fails(Command::RemoveDevice(own)));
        assert!(main.fails(Command::RemoveDevice(own)));
        let version = main.e.st.own_devices.version();
        assert!(!main.fails(Command::RemoveDevice(random())));
        assert_eq!(
            main.e.st.own_devices.version(),
            version,
            "nothing to change"
        );
        assert!(!main.fails(Command::LinkDevice));
        let mut all = main.e.st.own_devices.devices().to_vec();
        while all.len() < MAX_DEVICES {
            all.push(Device::of(&Identity::generate()));
        }
        let root = main.e.st.root.as_ref().unwrap();
        main.e.st.own_devices = root.sign(3, all).unwrap();
        assert!(main.fails(Command::LinkDevice), "full");
    }

    #[tokio::test]
    async fn a_device_taken_off_stops_and_the_others_change_their_keys() {
        let (mut main, mut second) = two_devices("off");
        let old = main.e.st.own_devices.clone();
        let (friend, device) = (random(), second.device());
        let (name, members) = ("Club".into(), vec![friend]);
        main.e.command(Command::CreateGroup { name, members });
        let g = *main.e.st.groups.keys().next().unwrap();
        main.e.command(Command::SendText {
            conv: ConvId::Group(g),
            channel: None,
            body: "hi".into(),
            reply: None,
        });
        let secret = main.e.st.groups[&g].state.secret;
        main.events();
        main.e.command(Command::RemoveDevice(device));
        assert!(main.events().iter().any(|e| {
            matches!(e, Event::OwnDevices(d) if d.len() == 1 && d[0].key == main.device())
        }));
        assert_ne!(main.e.st.groups[&g].state.secret, secret);
        assert!(!main.e.st.own_keys.contains_key(&g));
        assert_eq!(main.waits_for(&device), 0);

        let new = main.e.st.own_devices.clone();
        second.e.own_devices_learnt(old);
        assert!(second.events().is_empty(), "nothing new");
        let other = Bench::new("off-other").e.st.own_devices.clone();
        second.e.own_devices_learnt(other);
        assert!(!second.e.st.removed, "not ours");
        second.e.own_devices_learnt(new);
        assert!(second.e.st.removed && second.e.snapshot().removed);
        assert!(matches!(second.events()[..], [Event::Removed]));
        assert!(second.fails(Command::SetRelay("other:1".into())));
        assert!(second.e.st.relay.is_none());
    }

    #[tokio::test]
    async fn a_list_follows_one_signed_by_a_clock_ahead() {
        let (mut main, second) = two_devices("ahead");
        let ahead = now_millis() + 60_000;
        let root = main.e.st.root.clone().unwrap();
        main.e.st.own_devices = listed(&root, ahead, &[&main, &second]);
        main.e.remove_device(second.device());
        let list = &main.e.st.own_devices;
        assert_eq!((list.version(), list.devices().len()), (ahead + 1, 1));
    }

    #[tokio::test]
    async fn a_restored_main_device_takes_its_latest_list_from_the_relay() {
        let (main, _) = two_devices("stale");
        let root = main.e.st.root.clone().unwrap();
        let mut b = Bench::new("stale-restored");
        // as of a backup made before the second device
        b.e.st.me = root.public();
        let alone = Device::of(&main.e.id);
        b.e.st.own_devices = root.sign(1, vec![alone]).unwrap();
        b.e.st.root = Some(root.clone());
        b.e.id = main.e.id.clone();
        let record = root.record(&main.e.st.own_devices).unwrap();
        let answer = Internal::Devices(root.public(), Some(record.data));
        b.e.internal(answer);
        assert_eq!(b.e.st.own_devices, main.e.st.own_devices);
        assert_eq!(b.e.own_devices().len(), 2);
    }
}
