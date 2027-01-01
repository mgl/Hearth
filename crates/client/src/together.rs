//! The clients of one app, each on a relay of its own, seen as one by their
//! user: they have the same settings and passphrase, and one call at a time.

use crate::api::*;
use parking_lot::Mutex;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// What is set once, whatever the relay. Each profile holds all of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub voice: VoiceSettings,
    pub loudness: Loudness,
    pub push_to_talk: PushToTalk,
    pub updates: bool,
    pub graphics_card: bool,
    pub screen_sound: bool,
    pub link_previews: bool,
    pub file_scan: bool,
    pub appearance: Appearance,
    pub proxy: ProxySettings,
    pub picker: PickerSettings,
    pub preferences: Preferences,
    pub language: Option<String>,
    pub devices: DeviceChoice,
    pub alerts: AlertSettings,
    pub auto_lock: Option<u16>,
    pub background: Option<bool>,
    pub backups: Backups,
}

impl From<&Snapshot> for Settings {
    fn from(s: &Snapshot) -> Self {
        Self {
            voice: s.voice,
            loudness: s.loudness,
            push_to_talk: s.push_to_talk.clone(),
            updates: s.updates,
            graphics_card: s.graphics_card,
            screen_sound: s.screen_sound,
            link_previews: s.link_previews,
            file_scan: s.file_scan,
            appearance: s.appearance,
            proxy: s.proxy.clone(),
            picker: s.picker.clone(),
            preferences: s.preferences.clone(),
            language: s.language.clone(),
            devices: s.devices.clone(),
            alerts: s.alerts,
            auto_lock: s.auto_lock,
            background: s.background,
            backups: s.backups.clone(),
        }
    }
}

impl Settings {
    /// Follow `c`. Returns whether it changes one of the settings.
    fn follow(&mut self, c: &Command) -> bool {
        match c {
            Command::SetVoiceSettings(v) => self.voice = *v,
            Command::SetLoudness(l) => self.loudness = *l,
            Command::SetPushToTalk(p) => self.push_to_talk.clone_from(p),
            Command::SetUpdates(on) => self.updates = *on,
            Command::SetGraphicsCard(on) => self.graphics_card = *on,
            Command::SetScreenSound(on) => self.screen_sound = *on,
            Command::SetLinkPreviews(on) => self.link_previews = *on,
            Command::SetFileScan(on) => self.file_scan = *on,
            Command::SetAppearance(a) => self.appearance = *a,
            Command::SetProxy(p) => self.proxy.clone_from(p),
            Command::SetPicker(p) => self.picker.clone_from(p),
            Command::SetPreferences(p) => self.preferences.clone_from(p),
            Command::SetLanguage(l) => self.language.clone_from(l),
            Command::SetAudioDevices(d) => self.devices.clone_from(d),
            Command::SetAlerts(a) => self.alerts = *a,
            Command::SetAutoLock(minutes) => self.auto_lock = *minutes,
            Command::SetBackground(on) => self.background = *on,
            Command::SetBackups(b) => self.backups.clone_from(b),
            _ => return false,
        }
        true
    }

    /// What makes a client that has the settings `other` have these.
    fn instead_of(&self, other: &Self) -> Vec<Command> {
        let all = [
            Command::SetVoiceSettings(self.voice),
            Command::SetLoudness(self.loudness),
            Command::SetPushToTalk(self.push_to_talk.clone()),
            Command::SetUpdates(self.updates),
            Command::SetGraphicsCard(self.graphics_card),
            Command::SetScreenSound(self.screen_sound),
            Command::SetLinkPreviews(self.link_previews),
            Command::SetFileScan(self.file_scan),
            Command::SetAppearance(self.appearance),
            Command::SetProxy(self.proxy.clone()),
            Command::SetPicker(self.picker.clone()),
            Command::SetPreferences(self.preferences.clone()),
            Command::SetLanguage(self.language.clone()),
            Command::SetAudioDevices(self.devices.clone()),
            Command::SetAlerts(self.alerts),
            Command::SetAutoLock(self.auto_lock),
            Command::SetBackground(self.background),
            Command::SetBackups(self.backups.clone()),
        ];
        let changes = |c: &Command| {
            let mut changed = other.clone();
            changed.follow(c);
            changed != *other
        };
        all.into_iter().filter(changes).collect()
    }
}

#[derive(Default)]
struct Shared {
    clients: Vec<UnboundedSender<Command>>,
    /// Those of the first client that was ready, and what changed since.
    settings: Option<Settings>,
    /// The one of all the profiles, if they have one.
    passphrase: Option<Passphrase>,
}

/// What the clients of an app share ([`crate::ClientHandle::with`]).
#[derive(Clone, Default)]
pub struct Together(Arc<Mutex<Shared>>);

impl Together {
    /// The settings, once a client is ready.
    pub fn settings(&self) -> Option<Settings> {
        self.0.lock().settings.clone()
    }

    /// Of [`Self::settings`].
    pub fn backups(&self) -> Option<Backups> {
        let shared = self.0.lock();
        shared.settings.as_ref().map(|s| s.backups.clone())
    }

    /// What opens the profiles, and protects the next one, once one of them
    /// opened with it.
    pub fn passphrase(&self) -> Option<String> {
        self.0.lock().passphrase.as_ref().map(|p| p.0.clone())
    }

    /// The only profile gave its place to another, that of a backup or of our
    /// main device: the next client brings its own settings and passphrase.
    pub fn start_over(&self) {
        let mut shared = self.0.lock();
        shared.settings = None;
        shared.passphrase = None;
    }

    /// Whether there is more than one client.
    pub fn several(&self) -> bool {
        self.0.lock().clients.len() > 1
    }

    pub(crate) fn join(&self, client: &UnboundedSender<Command>) {
        self.0.lock().clients.push(client.clone());
    }

    /// A client is ready, with these settings: which ones it shows, after it
    /// was given what it had otherwise.
    pub(crate) fn settle(&self, theirs: Settings, client: &UnboundedSender<Command>) -> Settings {
        let settings = &mut self.0.lock().settings;
        let settings = settings.get_or_insert_with(|| theirs.clone());
        for c in settings.instead_of(&theirs) {
            let _ = client.send(c);
        }
        settings.clone()
    }

    /// The profile of a client has this passphrase, or none: all of them end
    /// up with the same, and with one rather than none.
    pub(crate) fn opened(&self, passphrase: Option<String>, client: &UnboundedSender<Command>) {
        let mut shared = self.0.lock();
        let set = |p: &Passphrase| Command::SetPassphrase(Some(p.clone()));
        match (&shared.passphrase, passphrase.map(Passphrase)) {
            (Some(ours), theirs) => {
                if theirs.is_none_or(|p| p.0 != ours.0) {
                    let _ = client.send(set(ours));
                }
            }
            (None, Some(theirs)) => {
                for other in shared.clients.iter().filter(|c| !c.same_channel(client)) {
                    let _ = other.send(set(&theirs));
                }
                shared.passphrase = Some(theirs);
            }
            (None, None) => {}
        }
    }

    /// A client is gone.
    pub(crate) fn leave(&self, client: &UnboundedSender<Command>) {
        self.0.lock().clients.retain(|c| !c.same_channel(client));
    }

    /// The user asks `client` for `c`: what the others do then.
    pub(crate) fn tell(&self, c: &Command, client: &UnboundedSender<Command>) {
        let mut shared = self.0.lock();
        let set = shared.settings.as_mut().is_some_and(|s| s.follow(c));
        let others = match c {
            _ if set => c.clone(),
            Command::SetPassphrase(p) => {
                shared.passphrase = p.clone().filter(|p| !p.0.is_empty());
                c.clone()
            }
            // one microphone, and one conversation to follow
            Command::StartCall(_)
            | Command::AcceptCall(_)
            | Command::JoinVoice(_)
            | Command::JoinRoom { .. } => Command::LeaveCall,
            _ => return,
        };
        shared.clients.retain(|c| !c.is_closed());
        for other in shared.clients.iter().filter(|c| !c.same_channel(client)) {
            let _ = other.send(others.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    fn settings() -> Settings {
        Settings {
            voice: VoiceSettings::default(),
            loudness: Loudness::default(),
            push_to_talk: PushToTalk::default(),
            updates: true,
            graphics_card: true,
            screen_sound: true,
            link_previews: true,
            file_scan: false,
            appearance: Appearance::default(),
            proxy: ProxySettings::default(),
            picker: PickerSettings::default(),
            preferences: Preferences::default(),
            language: None,
            devices: DeviceChoice::default(),
            alerts: AlertSettings::default(),
            auto_lock: None,
            background: None,
            backups: Backups::default(),
        }
    }

    /// All of them otherwise than by default.
    fn others() -> Settings {
        let device = AudioDevice {
            id: "2".into(),
            name: "Headset".into(),
        };
        Settings {
            voice: VoiceSettings::from_bits(0),
            loudness: Loudness {
                microphone: 150,
                speakers: 50,
            },
            push_to_talk: PushToTalk {
                on: true,
                key: "f9".into(),
            },
            updates: false,
            graphics_card: false,
            screen_sound: false,
            link_previews: false,
            file_scan: true,
            appearance: Appearance::Dark,
            proxy: ProxySettings {
                mode: ProxyMode::Off,
                ..Default::default()
            },
            picker: PickerSettings {
                tone: 3,
                ..Default::default()
            },
            preferences: Preferences {
                twelve_hours: true,
                ..Default::default()
            },
            language: Some("fr".into()),
            devices: DeviceChoice {
                input: Some(device),
                ..Default::default()
            },
            alerts: AlertSettings {
                do_not_disturb: true,
                ..Default::default()
            },
            auto_lock: Some(5),
            background: Some(false),
            backups: Backups::made(1),
        }
    }

    type Client = (UnboundedSender<Command>, UnboundedReceiver<Command>);

    fn clients<const N: usize>(all: &Together) -> [Client; N] {
        std::array::from_fn(|_| {
            let (tx, rx) = unbounded_channel();
            all.join(&tx);
            (tx, rx)
        })
    }

    fn told(c: &mut Client) -> Vec<String> {
        let told = std::iter::from_fn(|| c.1.try_recv().ok());
        told.map(|c| format!("{c:?}")).collect()
    }

    #[test]
    fn a_client_takes_the_settings_of_the_first_one() {
        let all = Together::default();
        let [mut a, mut b] = clients(&all);
        assert_eq!(all.settings(), None);
        assert_eq!(all.settle(others(), &a.0), others());
        assert!(told(&mut a).is_empty());
        assert_eq!(all.settle(settings(), &b.0), others());
        // each of them, and they make the same settings
        let mut theirs = settings();
        let mut n = 0;
        while let Ok(c) = b.1.try_recv() {
            assert!(theirs.follow(&c));
            n += 1;
        }
        assert_eq!((theirs, n), (others(), 18));
        // only what differs
        let mut nearly = others();
        nearly.updates = true;
        all.settle(nearly, &b.0);
        assert_eq!(told(&mut b), ["SetUpdates(false)"]);
        assert!(told(&mut a).is_empty());
    }

    #[test]
    fn a_setting_changes_for_all_and_the_rest_for_one() {
        let all = Together::default();
        let [mut a, mut b, c] = clients(&all);
        all.settle(settings(), &a.0);
        drop(c.1); // stopped
        all.tell(&Command::SetUpdates(false), &a.0);
        assert_eq!(told(&mut b), ["SetUpdates(false)"]);
        assert!(!all.settings().unwrap().updates);
        let backups = Backups::made(1);
        all.tell(&Command::SetBackups(backups.clone()), &a.0);
        assert_eq!(told(&mut b).len(), 1);
        assert_eq!(all.backups(), Some(backups));
        all.tell(&Command::SetPassphrase(Some(Passphrase("p".into()))), &b.0);
        assert_eq!(told(&mut a).len(), 1);
        all.tell(&Command::SetDisplayName("Al".into()), &a.0);
        all.tell(&Command::LeaveCall, &a.0);
        assert!(told(&mut a).is_empty() && told(&mut b).is_empty());
        assert_eq!(all.0.lock().clients.len(), 2);
    }

    #[test]
    fn all_the_profiles_have_one_passphrase() {
        let all = Together::default();
        let [mut a, mut b, mut c] = clients(&all);
        let ours = |s: &str| Some(s.to_string());
        let set = |s: &str| format!("SetPassphrase({:?})", Some(Passphrase(s.into())));
        all.opened(None, &a.0);
        assert_eq!(all.passphrase(), None);
        // one that has some protects the others
        all.opened(ours("p"), &b.0);
        assert_eq!(all.passphrase(), ours("p"));
        assert_eq!(
            (told(&mut a), told(&mut c)),
            (vec![set("p")], vec![set("p")])
        );
        assert!(told(&mut b).is_empty());
        // and one that has another, or none, takes it
        all.opened(ours("p"), &c.0);
        assert!(told(&mut c).is_empty());
        all.opened(ours("q"), &c.0);
        all.opened(None, &c.0);
        assert_eq!(told(&mut c).len(), 2);
        assert!(told(&mut a).is_empty() && told(&mut b).is_empty());
        // changed, then removed
        all.tell(&Command::SetPassphrase(Some(Passphrase("r".into()))), &a.0);
        assert_eq!(all.passphrase(), ours("r"));
        all.leave(&c.0);
        all.tell(&Command::SetPassphrase(None), &a.0);
        assert_eq!(all.passphrase(), None);
        assert_eq!((told(&mut b).len(), told(&mut c).len()), (2, 1));
    }

    #[test]
    fn a_profile_that_comes_from_elsewhere_brings_its_settings() {
        let all = Together::default();
        let [a, mut b] = clients(&all);
        all.settle(settings(), &a.0);
        all.opened(Some("p".into()), &a.0);
        told(&mut b);
        assert!(all.several());
        all.leave(&a.0);
        assert!(!all.several());
        all.start_over();
        assert_eq!((all.settings(), all.passphrase()), (None, None));
        all.opened(None, &b.0);
        assert_eq!(all.settle(others(), &b.0), others());
        assert!(told(&mut b).is_empty());
    }

    #[test]
    fn entering_a_call_leaves_the_one_on_another_relay() {
        let all = Together::default();
        let [mut a, mut b] = clients(&all);
        for c in [
            Command::StartCall([1; 32]),
            Command::AcceptCall([1; 32]),
            Command::JoinVoice([1; 16]),
        ] {
            all.tell(&c, &a.0);
            assert_eq!(told(&mut b), ["LeaveCall"]);
            assert!(told(&mut a).is_empty());
        }
    }
}
