//! Profiles and backups of earlier versions open for good.
//!
//! `tests/golden` has two files for each version `n` of the format: what its
//! types looked like (`profile-n.txt`), and a sealed state with one of each
//! (`profile-n.clos`). None ever changes.

use super::super::formats::{Format, VERSION, format};
use super::*;
use crate::api::{DailyBackup, MsgId};
use crate::content::DirectContent;
use clos_crypto::identity::Identity;
use clos_crypto::session::Shelf;
use clos_proto::PrekeyBundle;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// The oldest one that opens.
pub const FIRST: u8 = 22;

/// A state with one of each, as a map gives its entries in no set order.
fn filled() -> State {
    let mut st = State::new(0);
    let (other, id) = ([9; 32], [1; 16]);
    let devices = st.own_devices.verify(&st.me).unwrap();
    st.people.insert(other, Person { devices });
    st.strangers.push_back(other);
    st.pass_told.insert(other);
    st.passes.insert(other, id);
    st.left_out.insert(A, 1);
    st.list_sent.insert(other, 1);
    let shortcut = ("search".into(), "f9".into());
    st.preferences.shortcuts.extend([shortcut]);
    st.heard.insert(other, 1);
    st.did.insert((1, A), 1);
    st.display_name = "Ada".into();
    st.picture = Some(Arc::new(vec![1]));
    let text = "Away".into();
    st.status = Some(Status { text, until: None });
    st.turned_away.insert(other);
    st.auto_lock = Some(5);
    let key = SharedSeal::status(&[1; 32]);
    st.status_given.insert(other, (key.clone(), 1));
    st.status_keys.insert(other, key);
    let contact = Contact {
        name: "Bob".into(),
        announced: None,
        picture: None,
        status: None,
        accepted: true,
        unread: 1,
        alerts: Default::default(),
        pinned: true,
        lifetime: Some(60),
        calls: true,
        profile_sent: true,
        verified: true,
    };
    st.contacts.insert(other, contact);
    join(&mut st, "a", id, [3; 32]);
    let (key, sent_to) = (OwnSenderKey::generate(), [other].into());
    let gone = false;
    st.own_keys.insert(id, OwnGroupKey { key, sent_to, gone });
    st.joining.insert(id, [other].into());
    st.blocked.insert([8; 32], "Eve".into());
    st.push_history(message(1, Some(outgoing().view)));
    st.outbox.push_back(OutboxItem {
        req: 1,
        to: vec![(other, [6; 16])],
        payload: vec![1],
        msg: Some((A, id)),
        created: 1,
        ephemeral: false,
        handshake: None,
        sent: false,
        rings: false,
    });
    let part = Part {
        blob: id,
        key: [2; 32],
    };
    let mut sent = outgoing();
    sent.parts.push(part.clone());
    st.uploads.insert(id, sent);
    let file = FileRef {
        parts: vec![part],
        size: 1,
        name: String::new(),
        mime: String::new(),
        dims: None,
        duration_ms: None,
    };
    st.files.insert(id, file);
    st.saves.insert(id, (A, "b".into()));
    st.use_relay("relay.example:1").unwrap();
    st.volumes.insert(other, 50);
    st.language = Some("fr".into());
    st.device_names.insert(other, "Laptop".into());
    st.in_voice.insert(id, [(other, "general".into())].into());
    st.seen = std::collections::VecDeque::from([id]).into();
    let me = Identity::from_secret(&st.identity).unwrap();
    // with ourselves, for want of another
    let bundle = PrekeyBundle {
        key: me.key().clone(),
        signed_prekey: st.prekeys.signed_prekey(&me),
        one_time: st.prekeys.generate_one_time(1).pop(),
    };
    let peer = st.sessions.start(&me, &bundle).unwrap();
    st.sessions.seal(&peer, b"hello").unwrap();
    let key = OwnSenderKey::generate();
    st.group_keys.add(other, &key.distribution(id, &peer));
    let content = DirectContent::Message(Message::text(id, 0, "later".into()));
    let msg = Some((A, id));
    let plain = PendingPlain {
        content,
        created: 1,
        msg,
    };
    st.pending_plain.insert(other, [plain].into());
    let mut key = OwnSenderKey::generate();
    let m = key.encrypt(id, me.public, b"later").unwrap();
    let tagger = key.taggers(&m)(&other);
    let envelope = PendingEnvelope {
        payload: vec![1],
        tagger,
        msg,
    };
    st.pending_envelopes.insert(other, [envelope].into());
    let (msg, payload) = group_envelope(id, &[3; 32], b"early");
    st.pending_group.push_back(PendingGroup {
        msg: tagged(msg, 1),
        ts: 1,
    });
    st.pending_sealed.push_back(sealed(1, payload));
    st.entered = Some(id);
    let key = BackupKey::new(PASSPHRASE).unwrap();
    st.backups.last = Some(1);
    st.backups.daily = Some(DailyBackup::new("backups".as_ref(), key, 1));
    st
}

const PASSPHRASE: &str = "horse";

fn golden(file: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(file)
}

#[test]
fn profiles_of_all_versions_open() {
    let how = "What a profile holds changed. Its new format needs a new version and a way to read \
               the last one: see client/src/store/formats.rs. If a type or a field only has a new \
               name, give it the old one with #[serde(rename)].";
    let files =
        |v: u8| [format!("profile-{v}.txt"), format!("profile-{v}.clos")].map(|f| golden(&f));
    if std::env::var_os("CLOS_BLESS").is_some() {
        let [shape, state] = files(VERSION);
        assert!(
            !shape.exists(),
            "version {VERSION} is recorded for good. {how}"
        );
        std::fs::write(shape, (format(VERSION).unwrap().shape)()).unwrap();
        let body = postcard::to_allocvec(&(Pages::default(), filled())).unwrap();
        let sealer = Sealer::create(Some(PASSPHRASE)).unwrap();
        std::fs::write(state, sealer.seal(body)).unwrap();
    }
    for version in FIRST..=VERSION {
        let [shape, state] = files(version);
        let kept = std::fs::read_to_string(shape).unwrap_or_default();
        let format = format(version).unwrap_or_else(|| panic!("version {version} is lost. {how}"));
        let shape = (format.shape)();
        assert!(
            !kept.is_empty() && shape::reads(&shape, &kept),
            "version {version}. {how}"
        );
        if version == VERSION {
            // git may have changed the ends of the lines
            assert!(kept.lines().eq(shape.lines()), "{how}");
        }

        let state = std::fs::read(state).unwrap();
        assert_eq!(state[4], version);
        let (_, saved) = Sealer::open(&state, Some(PASSPHRASE), |_| None).unwrap();
        let encoded = saved.encoded();
        let (pages, st) = saved.read(|_| unreachable!("no page")).unwrap();
        if version == VERSION {
            let again = postcard::to_allocvec(&(pages, &st)).unwrap();
            assert!(again == encoded, "read, then written otherwise. {how}");
        }
        let id = [1; 16];
        assert_eq!(st.display_name, "Ada");
        assert_eq!(st.contacts[&[9; 32]].name, "Bob");
        assert!(st.contacts[&[9; 32]].verified);
        let group = &st.groups[&id].state;
        assert_eq!(group.name, "a");
        assert_eq!(group.channels, ["general".into()]);
        assert_eq!(group.rooms, ["general".into()]);
        assert!(group.past);
        assert_eq!(st.in_voice[&id][&[9; 32]], "general");
        assert_eq!(st.entered, Some(id));
        assert_eq!(st.blocked[&[8; 32]], "Eve");
        assert_eq!(st.history[&ConvId::Direct([9; 32])][0].body, "m1");
        assert!(st.seen.ids().contains(&id));
        let me = Identity::from_secret(&st.identity).unwrap();
        assert!(st.sessions.has_session(&me.public));
        assert!(st.group_keys.has(&id, &[9; 32]));
        assert_eq!(
            (st.files.len(), st.uploads.len(), st.outbox.len()),
            (1, 1, 1)
        );
        assert_eq!(st.relay.unwrap().addr, "relay.example:1");
    }
}

/// A format of the tests alone: messages had no "new: " before them, and a
/// state none before the name.
#[derive(Serialize, Deserialize)]
pub struct Old(State);
/// Its version.
pub const OLD: u8 = 0;

#[derive(Deserialize)]
pub struct OldMessage(MessageView);
#[derive(Deserialize)]
pub struct OldId(MsgId);

impl Format for Old {
    type Message = OldMessage;
    type Id = OldId;
    type Sessions = Shelf;

    fn add_page(&mut self, conv: ConvId, messages: Vec<OldMessage>) -> u64 {
        let h = self.0.history.entry(conv).or_default();
        messages.into_iter().for_each(|m| h.push_back(m.0));
        0
    }

    fn add_sessions(&mut self, sessions: Shelf) -> u64 {
        self.0.sessions.put(sessions)
    }

    fn set_seen(&mut self, ids: VecDeque<OldId>) {
        self.0.seen = ids.into_iter().map(|i| i.0).collect::<VecDeque<_>>().into();
    }
}

impl From<Old> for State {
    fn from(Old(mut st): Old) -> Self {
        st.display_name.insert_str(0, "new: ");
        for h in st.history.values_mut() {
            for at in 0..h.len() {
                h.get_mut(at).unwrap().body.insert_str(0, "new: ");
            }
        }
        st
    }
}

/// The same state as if the version [`OLD`] had written it.
fn aged(state: &[u8], passphrase: Option<&str>, key: Option<Vec<u8>>) -> Vec<u8> {
    let (sealer, saved) = Sealer::open(state, passphrase, |_| key).unwrap();
    sealer.seal_as(OLD, saved.encoded())
}

#[test]
fn an_older_profile_is_converted_once_wherever_its_first_save_is_cut() {
    for n in 0.. {
        let (dir, mut s, mut st) = two_conversations();
        st.display_name = "Ada".into();
        for id in 0..=IDS as u32 {
            let mut long = [0; 16];
            long[..4].copy_from_slice(&id.to_le_bytes());
            st.mark_seen(long);
        }
        s.save(&mut st).unwrap();
        drop(s);
        let file = dir.join("state.clos");
        let [key] = &keys(&dir)[..] else { panic!() };
        let old = aged(
            &std::fs::read(&file).unwrap(),
            None,
            std::fs::read(key).ok(),
        );
        std::fs::write(&file, old).unwrap();
        let before = pages(&dir);
        assert_eq!(before.len(), 4);

        let open = || {
            let (s, st) = Storage::open(&dir, None, 0).unwrap();
            assert_eq!(st.display_name, "new: Ada", "step {n}");
            for conv in [A, B] {
                let bodies: Vec<_> = st.history[&conv].iter().map(|m| &m.body[..]).collect();
                assert_eq!(bodies, ["new: m1"], "step {n}");
            }
            assert_eq!(st.seen.ids().len(), IDS + 1, "step {n}");
            (s, st)
        };
        let (mut s, mut st) = open();
        assert_eq!(pages(&dir), before, "reading changes nothing");
        cut::before(n);
        let saved = s.save(&mut st).is_ok();
        let whole = cut::left() > 0;
        cut::before(usize::MAX);
        drop(s);
        let (mut s, mut st) = open();
        assert_eq!(pages(&dir).len(), 4);
        if whole {
            assert!(saved && n > 8, "{n} steps");
            assert_eq!(std::fs::read(&file).unwrap()[4], VERSION);
            let after = pages(&dir);
            assert!(after.is_disjoint(&before), "none keeps the old format");
            s.save(&mut st).unwrap();
            assert_eq!(pages(&dir), after, "that was once");
        }
        std::fs::remove_dir_all(&dir).ok();
        if whole {
            break;
        }
    }
}

#[test]
fn an_older_backup_is_restored() {
    let mut st = State::new(0);
    st.display_name = "Ada".into();
    st.push_history(message(1, None));
    let old = aged(
        &st.backup(&BackupKey::new(PASSPHRASE).unwrap(), 0).unwrap(),
        Some(PASSPHRASE),
        None,
    );
    let (dir, mut s, _) = two_conversations();
    let mut st = s.restore(&old, PASSPHRASE, &[]).unwrap();
    s.save(&mut st).unwrap();
    drop(s);
    let (_s, st) = Storage::open(&dir, Some(PASSPHRASE), 0).unwrap();
    assert_eq!(st.display_name, "new: Ada");
    assert_eq!(st.history[&ConvId::Direct([9; 32])][0].body, "new: m1");
    assert!(st.restored);
    std::fs::remove_dir_all(dir).ok();
}
