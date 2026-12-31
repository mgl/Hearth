//! Profiles and backups of earlier versions open for good.
//!
//! `tests/golden` has two files for each version `n` of the format: what its
//! types looked like (`profile-n.txt`), and a sealed state with one of each
//! (`profile-n.hearth`). None ever changes.

use super::super::formats::{Format, VERSION, format};
use super::*;
use crate::api::{DailyBackup, MsgId};
use crate::content::DirectContent;
use hearth_crypto::identity::Identity;
use hearth_proto::PrekeyBundle;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// The oldest one that opens.
pub const FIRST: u8 = 8;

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
    };
    st.contacts.insert(other, contact);
    join(&mut st, "a", id, [3; 32]);
    let (key, sent_to) = (OwnSenderKey::generate(), [other].into());
    st.own_keys.insert(id, OwnGroupKey { key, sent_to });
    st.joining.insert(id, [other].into());
    st.blocked.insert([8; 32], "Eve".into());
    st.push_history(message(1, Some(outgoing().view)));
    st.outbox.push_back(OutboxItem {
        req: 1,
        to: vec![other],
        payload: vec![1],
        msg: Some((A, id)),
        created: 1,
        ephemeral: false,
        handshake: None,
        sent: false,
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
    st.in_voice.insert(id, [other].into());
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
    let envelope = PendingEnvelope {
        payload: vec![1],
        msg,
    };
    st.pending_envelopes.insert(other, [envelope].into());
    let (msg, payload) = group_envelope(id, &[3; 32], b"early");
    st.pending_group.push_back(PendingGroup { msg, ts: 1 });
    st.pending_sealed
        .push_back(PendingSealed { ts: 1, payload });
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
        |v: u8| [format!("profile-{v}.txt"), format!("profile-{v}.hearth")].map(|f| golden(&f));
    if std::env::var_os("HEARTH_BLESS").is_some() {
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
        assert_eq!(st.groups[&id].state.name, "a");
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

    fn add_page(&mut self, conv: ConvId, messages: Vec<OldMessage>) -> u64 {
        let h = self.0.history.entry(conv).or_default();
        messages.into_iter().for_each(|m| h.push_back(m.0));
        0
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
        let file = dir.join("state.hearth");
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
fn a_profile_of_version_8_keeps_its_pages() {
    let (dir, mut s, mut st) = two_conversations();
    for id in 0..=IDS as u32 {
        let mut long = [0; 16];
        long[..4].copy_from_slice(&id.to_le_bytes());
        st.mark_seen(long);
    }
    st.backups = Default::default();
    s.save(&mut st).unwrap();
    drop(s);
    let file = dir.join("state.hearth");
    let [key] = &keys(&dir)[..] else { panic!() };
    let state = std::fs::read(&file).unwrap();
    let key = std::fs::read(key).ok();
    let (sealer, saved) = Sealer::open(&state, None, |_| key).unwrap();
    let mut encoded = saved.encoded().to_vec();
    // it ended before what there is to know of backups, and how loud all is
    let new = postcard::to_allocvec(&(&st.backups, &st.loudness)).unwrap();
    assert_eq!(encoded.split_off(encoded.len() - new.len()), new);
    std::fs::write(&file, sealer.seal_as(8, encoded)).unwrap();
    let before = pages(&dir);
    for _ in 0..2 {
        let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
        for conv in [A, B] {
            assert_eq!(st.history[&conv][0].body, "m1");
        }
        assert_eq!(st.seen.ids().len(), IDS + 1);
        assert_eq!(st.backups.remind, 0);
        assert_eq!(st.loudness, Default::default());
        s.save(&mut st).unwrap();
        assert_eq!(pages(&dir), before, "they are the same in both");
        assert_eq!(std::fs::read(&file).unwrap()[4], VERSION);
    }
    std::fs::remove_dir_all(&dir).ok();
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
