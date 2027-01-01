//! A profile that comes back from a backup.

use super::*;
use crate::store::BackupKey;

impl Engine {
    /// Whether the profile of `backup` took the place of this one, which
    /// then has to stop.
    pub(super) fn restore(
        &mut self,
        backup: &[u8],
        passphrase: &str,
        here: &[IdentityKey],
    ) -> bool {
        if !self.st.is_new() {
            self.error(text!(
                "Only a new profile can take a backup: this one has contacts."
            ));
            self.emit(Event::NotRestored { here: false });
            return false;
        }
        match self.storage.restore(backup, passphrase, here) {
            Ok(mut st) => {
                // that of the network we are on
                st.proxy = std::mem::take(&mut self.st.proxy);
                st.relay = st.relay.map(Relay::portable);
                self.st = st;
                true
            }
            Err(e) => {
                let here = e.is::<crate::store::AlreadyHere>();
                self.error(if here {
                    text!("An identity of this backup is already in Hearth: it stays as it is.")
                } else {
                    text!(
                        "Could not open the backup: %{error}.",
                        error = format!("{e:#}")
                    )
                });
                self.emit(Event::NotRestored { here });
                false
            }
        }
    }

    pub(super) fn back_up(&mut self, passphrase: &Passphrase) {
        let key = BackupKey::new(&passphrase.0);
        match key.and_then(|k| self.st.backup(&k, now_millis())) {
            Ok(b) => self.emit(Event::Backup(b)),
            Err(e) => self.error(text!(
                "Could not back up: %{error}",
                error = format!("{e:#}")
            )),
        }
    }

    pub(super) fn back_up_daily(&mut self) {
        let daily = self.st.backups.daily.as_ref();
        let made = daily.and_then(|d| {
            let made = self.st.backup(&d.key, now_millis());
            made.inspect_err(|e| tracing::error!("no backup today: {e:#}"))
                .ok()
        });
        self.emit(Event::DailyBackup(made));
    }

    /// After a restoration, tell those we know. It also gives them a session
    /// that both sides can use, whatever happened since the backup.
    pub(super) fn tell_restored(&mut self) {
        if !std::mem::take(&mut self.st.restored) {
            return;
        }
        self.dirty = true;
        // they may have changed since
        self.check_devices = true;
        for g in self.st.groups.values_mut() {
            // our next change comes after those of the lost profile
            g.made = g.made.max(now_millis());
        }
        for p in self.known_people() {
            self.send_direct(p, DirectContent::Restored, None);
        }
        self.tell_own(&Own::Restored);
    }

    /// Our contacts and the members of our groups.
    pub(super) fn known_people(&self) -> BTreeSet<IdentityKey> {
        self.people_of(|_| true)
    }

    /// The same without those we only share large groups with: too many to
    /// tell each of them something now and then.
    pub(super) fn close_people(&self) -> BTreeSet<IdentityKey> {
        self.people_of(|s| !s.is_large())
    }

    fn people_of(&self, which: impl Fn(&GroupState) -> bool) -> BTreeSet<IdentityKey> {
        let groups = self.st.groups.values();
        let groups = groups.filter(|g| g.accepted && which(&g.state));
        let members = groups.flat_map(|g| g.state.members.iter());
        let contacts = self.st.contacts.iter().filter(|(_, c)| c.accepted);
        contacts.map(|(p, _)| p).chain(members).copied().collect()
    }

    /// Tell `from` again what they may have lost.
    pub(super) fn peer_restored(&mut self, from: IdentityKey) {
        let me = self.me();
        self.give_presence_again(&from);
        for d in self.devices_of(&from).to_vec() {
            self.st.pass_told.remove(&d);
        }
        let shared = |g: &&Group| g.accepted && g.state.members.contains(&from);
        let groups: Vec<_> = self.st.groups.values().filter(shared).cloned().collect();
        for g in groups {
            for key in g.state.keys() {
                let Some(own) = self.st.own_keys.get_mut(&key) else {
                    continue;
                };
                // our key goes with our next message
                own.sent_to.remove(&from);
                for d in self
                    .st
                    .people
                    .get(&from)
                    .map_or(&[][..], |p| p.devices.keys())
                {
                    own.sent_to.remove(d);
                }
            }
            let group = g.state.id;
            if !g.state.is_large() {
                self.tell_member(from, group, false);
            }
            if g.state.rank(&me).is_some() {
                self.send_direct(from, DirectContent::GroupState(g.state), None);
            }
            self.tell_if_in_voice(from, group);
        }
        if let Some(c) = self.st.contacts.get_mut(&from).filter(|c| c.accepted) {
            c.profile_sent = false;
            let lifetime = c.lifetime;
            self.send_direct(from, DirectContent::Lifetime(lifetime), None);
            self.send_profile_if_needed(from);
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::*;

    fn waiting(b: &mut Bench, peer: IdentityKey) -> Vec<DirectContent> {
        let waiting = b.e.st.pending_plain.remove(&peer);
        waiting.into_iter().flatten().map(|p| p.content).collect()
    }

    /// A bench in a group of its own with `peer`, and `peer`'s own group.
    fn bench(what: &str, peer: IdentityKey) -> (Bench, GroupId, GroupId) {
        let mut b = Bench::new(what);
        b.e.command(Command::SetDisplayName("Alice".into()));
        for name in ["ours", "theirs"] {
            let (name, members) = (name.into(), vec![peer]);
            b.e.command(Command::CreateGroup { name, members });
        }
        let id = |name| {
            let mut groups = b.e.st.groups.values();
            groups.find(|g| g.state.name == name).unwrap().state.id
        };
        let (ours, theirs) = (id("ours"), id("theirs"));
        b.e.st.groups.get_mut(&theirs).unwrap().state.admins[0].id = peer;
        (b, ours, theirs)
    }

    #[tokio::test]
    async fn a_restored_profile_tells_those_it_knows_once() {
        let (peer, friend, stranger) = (random(), random(), random());
        let (mut b, ours, _) = bench("restored", peer);
        b.e.ensure_contact(friend, true);
        b.e.ensure_contact(stranger, false);
        waiting(&mut b, peer);
        b.e.tell_restored();
        assert!(b.e.st.pending_plain.is_empty(), "not from a backup");
        b.e.st.restored = true;
        b.e.dirty = false;
        let before = now_millis();
        b.e.tell_restored();
        assert!(b.e.dirty && !b.e.st.restored);
        for p in [peer, friend] {
            assert!(matches!(waiting(&mut b, p)[..], [DirectContent::Restored]));
        }
        assert!(b.e.st.pending_plain.is_empty(), "nor a stranger, nor us");
        let changes = |b: &Bench| b.e.st.groups[&ours].state.changes_of(&b.e.me());
        assert_eq!(changes(&b), 1, "nothing changed yet");
        let (group, name) = (ours, "new".into());
        b.e.command(Command::RenameGroup { group, name });
        assert!(changes(&b) > before);
    }

    #[tokio::test]
    async fn a_peer_back_from_a_backup_is_told_again() {
        let peer = random();
        let (mut b, ours, theirs) = bench("told-again", peer);
        let conv = ConvId::Direct(peer);
        b.e.ensure_contact(peer, true);
        let secs = Some(3600);
        b.e.command(Command::SetLifetime { conv, secs });
        for g in [ours, theirs] {
            b.e.command(Command::SendText {
                conv: ConvId::Group(g),
                channel: None,
                body: "hi".into(),
                reply: None,
            });
            assert!(b.e.st.own_keys[&g].sent_to.contains(&peer));
        }
        b.e.command(Command::JoinVoice(theirs));
        waiting(&mut b, peer);
        b.e.direct(random(), 0, DirectContent::Restored);
        assert!(b.e.st.pending_plain.is_empty(), "nothing in common");
        b.e.direct(peer, 0, DirectContent::Restored);
        for g in [ours, theirs] {
            assert!(!b.e.st.own_keys[&g].sent_to.contains(&peer));
        }
        let told = waiting(&mut b, peer);
        let told: Vec<String> = told
            .iter()
            .map(|c| match c {
                DirectContent::GroupState(s) => format!("state of {}", s.name),
                DirectContent::VoicePresence { group, room } => {
                    format!("in voice: {} {}", *group == theirs, room.is_some())
                }
                DirectContent::Lifetime(secs) => format!("{secs:?}"),
                DirectContent::Profile { name, .. } => name.clone(),
                DirectContent::Member { name, hello, .. } => format!("{name} {hello}"),
                other => panic!("{other:?}"),
            })
            .collect();
        // groups come in any order
        assert_eq!(told.len(), 6);
        for what in [
            "state of ours",
            "in voice: true true",
            "Some(3600)",
            "Alice",
            "Alice false",
        ] {
            assert!(told.iter().any(|t| t == what), "{what} in {told:?}");
        }
    }

    #[tokio::test]
    async fn a_backup_takes_the_place_of_a_new_profile_only() {
        let (mut b, _, theirs) = bench("backup", random());
        b.e.command(Command::SendText {
            conv: ConvId::Group(theirs),
            channel: None,
            body: "hi".into(),
            reply: None,
        });
        // tokens, as serialized: those of a relay whose key is 7s, none left
        let none = postcard::to_allocvec(&*b.e.st.tokens.lock()).unwrap();
        let some = [&[7; 32][..], &none[32..]].concat();
        *b.e.st.tokens.lock() = postcard::from_bytes(&some).unwrap();
        let key = BackupKey::new("open").unwrap();
        let backup = b.e.st.backup(&key, 0).unwrap();
        assert!(!b.e.restore(&backup, "open", &[]), "in use");
        let mut new = Bench::new("backup-new");
        assert!(!new.e.restore(&backup, "wrong", &[]));
        assert!(!new.e.restore(&backup, "open", &[b.e.me()]), "twice");
        let told: Vec<_> = std::iter::from_fn(|| new.events.try_recv().ok()).collect();
        let refused = [false, true].map(|here| format!("{:?}", Event::NotRestored { here }));
        let told = told.iter().map(|e| format!("{e:?}"));
        let told: Vec<_> = told.filter(|e| e.starts_with("NotRestored")).collect();
        assert_eq!(told, refused);
        assert!(!new.e.st.restored);
        assert!(new.e.restore(&backup, "open", &[]));
        assert!(new.e.st.restored && new.e.st.own_keys.is_empty());
        assert_eq!(new.e.st.groups.len(), 2);
        let tokens = postcard::to_allocvec(&*new.e.st.tokens.lock()).unwrap();
        assert_eq!(tokens, none, "they serve once");
        assert!(new.e.storage.sealer.has_passphrase());
    }

    #[tokio::test]
    async fn the_backup_of_the_day_needs_nobody() {
        let mut b = Bench::new("backup-daily");
        let made = |b: &mut Bench| {
            b.e.command(Command::BackUpDaily);
            let mut told = std::iter::from_fn(|| b.events.try_recv().ok());
            told.find_map(|e| match e {
                Event::DailyBackup(made) => Some(made),
                _ => None,
            })
        };
        assert_eq!(made(&mut b), Some(None), "none was asked for");
        let key = BackupKey::new("open").unwrap();
        assert!(key.opens_with("open") && !key.opens_with("Open"));
        assert_eq!(format!("{key:?}"), "BackupKey(…)");
        let backups = Backups {
            daily: Some(DailyBackup::new("folder".as_ref(), key, 0)),
            ..Backups::default()
        };
        b.e.command(Command::SetBackups(backups.clone()));
        assert!(b.e.dirty);
        assert_eq!(b.e.snapshot().backups, backups);
        let by_hand = Passphrase("by hand".into());
        b.e.command(Command::Backup(by_hand));
        let mut told = std::iter::from_fn(|| b.events.try_recv().ok());
        assert!(told.any(|e| matches!(e, Event::Backup(_))));
        let backup = made(&mut b).flatten().unwrap();
        assert_eq!(b.e.st.backups, backups, "the app says when it is written");
        let mut new = Bench::new("backup-daily-new");
        assert!(!new.e.restore(&backup, "wrong", &[]));
        assert!(new.e.restore(&backup, "open", &[]));
        assert_eq!(new.e.st.backups.daily, None, "that folder is elsewhere");
        assert!(new.e.st.backups.last.is_some());
    }
}
