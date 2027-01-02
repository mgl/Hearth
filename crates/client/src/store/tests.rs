use super::cut;
use super::history::Pages;
use super::history::{IDS, PAGE, PEERS};
use super::seal::argon2_key;
use super::*;
use crate::api::{
    AttachmentView, Audience, ConvId, MAX_PINS, MessageStatus, MessageView, Pin, Status,
};
use crate::content::{FileRef, GroupState, Message, Part};
use crate::group::{Group, GroupEdit};
use clos_crypto::identity::Identity;
use clos_crypto::prims::random;
use clos_crypto::seal::SharedSeal;
use clos_crypto::sender_key::{GroupId, GroupMessage, OwnSenderKey, Tagged};
use clos_crypto::x3dh::PrekeyStore;
use clos_proto::PrekeyBundle;
use std::collections::BTreeSet;
use std::sync::Arc;

pub mod formats;
pub mod shape;

/// [`Preferences::history`] of a new profile.
const HISTORY: usize = 5000;

fn group(st: &mut State, name: &str) -> (GroupId, [u8; 32]) {
    let (id, secret) = (random::<16>(), random::<32>());
    join(st, name, id, secret);
    (id, secret)
}

fn join(st: &mut State, name: &str, id: GroupId, secret: [u8; 32]) {
    let mut state = GroupState::new(name.into(), [1; 32], vec![[1; 32], [2; 32]]);
    (state.id, state.secret) = (id, secret);
    st.groups.insert(id, Group::new(state, [1; 32], true));
}

fn group_envelope(g: GroupId, secret: &[u8; 32], body: &[u8]) -> (GroupMessage, Vec<u8>) {
    let gm = OwnSenderKey::generate().encrypt(g, [2; 32], body).unwrap();
    let sealed = SharedSeal::group(secret).seal(&postcard::to_allocvec(&gm).unwrap());
    (gm, sealed)
}

fn tagged(message: GroupMessage, tag: u8) -> Tagged {
    let tag = [tag; 16];
    Tagged { message, tag }
}

/// An envelope whose tag is its time.
fn sealed(ts: u64, payload: Vec<u8>) -> PendingSealed {
    let tag = [ts as u8; 16];
    PendingSealed { ts, tag, payload }
}

#[test]
fn group_envelopes_open_with_their_own_group_only() {
    let mut st = State::new(0);
    assert_eq!(st.open_group(&random::<100>()), None);
    let (a, a_secret) = group(&mut st, "a");
    let (b, b_secret) = group(&mut st, "b");
    let (gm, sealed) = group_envelope(a, &a_secret, b"to a");
    assert_eq!(st.open_group(&sealed), Some(gm));
    let (gm, sealed) = group_envelope(b, &b_secret, b"to b");
    assert_eq!(st.open_group(&sealed), Some(gm));
    // a message of group b sealed under a's key is not a's
    let (_, sealed) = group_envelope(b, &a_secret, b"mislabelled");
    assert_eq!(st.open_group(&sealed), None);
    // not a group message
    let not_gm = SharedSeal::group(&a_secret).seal(b"x");
    assert_eq!(st.open_group(&not_gm), None);
    // a group we are not in
    let (_, sealed) = group_envelope(random::<16>(), &random::<32>(), b"other");
    assert_eq!(st.open_group(&sealed), None);
    // the hint matches but the content was changed
    let (_, mut sealed) = group_envelope(a, &a_secret, b"to a");
    *sealed.last_mut().unwrap() ^= 1;
    assert_eq!(st.open_group(&sealed), None);
}

#[test]
fn late_envelopes_open_with_the_secrets_a_group_had() {
    let mut st = State::new(0);
    let (g, first) = group(&mut st, "g");
    let late = |secret: &[u8; 32]| group_envelope(g, secret, b"late");
    let gr = st.groups.get_mut(&g).unwrap();
    // a change that keeps the secret keeps no old one
    assert!(gr.edit(&[1; 32], GroupEdit::Rename("renamed".into())));
    assert!(gr.old_secrets.is_empty());
    let mut rotate = |n: u8| {
        let gr = st.groups.get_mut(&g).unwrap();
        assert!(gr.edit(&[1; 32], GroupEdit::Add(vec![[n; 32]])));
        assert!(gr.edit(&[1; 32], GroupEdit::Remove([n; 32])));
        gr.state.secret
    };
    let [second, third, fourth] = [3, 4, 5].map(&mut rotate);
    assert_eq!(st.groups[&g].old_secrets, [third, second]);
    for secret in [fourth, third, second] {
        let (gm, sealed) = late(&secret);
        assert_eq!(st.open_group(&sealed), Some(gm));
    }
    // older than the secrets kept
    assert_eq!(st.open_group(&late(&first).1), None);
}

#[test]
fn kept_envelopes_open_once_their_group_is_known() {
    let mut st = State::new(0);
    let id = random::<16>();
    let secret = random::<32>();
    let (first, e1) = group_envelope(id, &secret, b"early");
    let (second, e2) = group_envelope(id, &secret, b"early too");
    st.keep_sealed(sealed(1, e1));
    st.keep_sealed(sealed(2, vec![7; 50]));
    st.keep_sealed(sealed(3, e2));
    assert!(st.take_openable().is_empty());
    assert_eq!(st.pending_sealed.len(), 3);

    // the invite arrives
    join(&mut st, "late", id, secret);
    assert_eq!(
        st.take_openable(),
        [(1, tagged(first, 1)), (3, tagged(second, 3))]
    );
    let left: Vec<u64> = st.pending_sealed.iter().map(|p| p.ts).collect();
    assert_eq!(left, [2]);
}

#[test]
fn unopened_envelopes_are_bounded_oldest_first() {
    let mut st = State::new(0);
    for ts in 0..PENDING_SEALED_MAX as u64 + 3 {
        st.keep_sealed(sealed(ts, vec![0; 10]));
    }
    assert_eq!(st.pending_sealed.len(), PENDING_SEALED_MAX);
    assert_eq!(st.pending_sealed.front().unwrap().ts, 3);

    let mut st = State::new(0);
    let big = PENDING_SEALED_BYTES / 4;
    for ts in 0..4 {
        st.keep_sealed(sealed(ts, vec![0; big]));
    }
    assert_eq!(st.pending_sealed.len(), 4, "exactly the limit is kept");
    st.keep_sealed(sealed(4, vec![0]));
    let left: Vec<u64> = st.pending_sealed.iter().map(|p| p.ts).collect();
    assert_eq!(left, [1, 2, 3, 4]);
    // one envelope over the limit on its own is not kept
    st.keep_sealed(sealed(5, vec![0; PENDING_SEALED_BYTES + 1]));
    assert!(st.pending_sealed.is_empty());
}

#[test]
fn persist_roundtrip_and_lock() {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    st.display_name = "alice".into();
    s.save(&mut st).unwrap();
    assert!(
        Storage::open(&dir, None, 0).is_err(),
        "second instance must be refused"
    );
    drop(s);
    let (_s, st2) = Storage::open(&dir, None, 0).unwrap();
    assert_eq!(st2.display_name, "alice");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn passphrase_protected() {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let (s, _) = Storage::open(&dir, Some("correct horse"), 0).unwrap();
    assert!(s.sealer.has_passphrase());
    assert_eq!(keys(&dir).len(), 0);
    drop(s);
    let locked = |p| Locked::of(&format!("{:#}", Storage::open(&dir, p, 0).err().unwrap()));
    assert_eq!(locked(Some("wrong")), Some(Locked::WrongPassphrase));
    assert_eq!(locked(None), Some(Locked::NeedsPassphrase));
    assert!(Storage::open(&dir, Some("correct horse"), 0).is_ok());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_passphrase_is_set_changed_and_removed() {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let save = |s: &mut Storage, st: &mut State| s.save(st).unwrap();
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    assert!(!s.sealer.has_passphrase());
    assert_eq!(keys(&dir).len(), 1);
    st.display_name = "alice".into();
    s.set_passphrase(Some("first")).unwrap();
    assert!(s.sealer.has_passphrase());
    let other = dir.join("state-notes");
    std::fs::write(&other, b"").unwrap();
    save(&mut s, &mut st);
    assert_eq!(keys(&dir).len(), 0, "the passphrase replaces it");
    assert!(other.exists(), "not a key");
    drop(s);
    assert!(Storage::open(&dir, None, 0).is_err());
    let (mut s, mut st) = Storage::open(&dir, Some("first"), 0).unwrap();
    assert_eq!(st.display_name, "alice");
    s.set_passphrase(Some("second")).unwrap();
    save(&mut s, &mut st);
    drop(s);
    assert!(Storage::open(&dir, Some("first"), 0).is_err());
    let (mut s, mut st) = Storage::open(&dir, Some("second"), 0).unwrap();
    // an empty passphrase is none
    s.set_passphrase(Some("")).unwrap();
    assert!(!s.sealer.has_passphrase());
    save(&mut s, &mut st);
    drop(s);
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    assert_eq!(st.display_name, "alice");
    assert!(!s.sealer.has_passphrase());
    // a key that cannot be removed (here a directory in its place) fails
    // the save, and the next save tries again
    let [key] = &keys(&dir)[..] else { panic!() };
    std::fs::remove_file(key).unwrap();
    std::fs::create_dir_all(key.join("x")).unwrap();
    s.set_passphrase(Some("third")).unwrap();
    let e = s.save(&mut st).unwrap_err();
    assert!(e.to_string().contains("old state key"), "{e}");
    std::fs::remove_dir_all(key).unwrap();
    std::fs::write(key, [0u8; 32]).unwrap();
    save(&mut s, &mut st);
    assert_eq!(keys(&dir).len(), 0);
    // done: the next saves do not look for keys
    std::fs::write(key, [0u8; 32]).unwrap();
    save(&mut s, &mut st);
    assert_eq!(keys(&dir).len(), 1);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_passphrase_gives_the_key_other_argon2id_implementations_give() {
    // argon2-cffi: Argon2id, 64 MiB, 3 passes, 1 lane
    let salt = std::array::from_fn(|i| i as u8);
    let key = argon2_key("correct horse", &salt).unwrap();
    assert_eq!(
        hex(&key[..]),
        "e3c889ca40ed01e6b6771fc8a5bf16e35ad60b41c9bd5d7e6d63adf51e50b0fd"
    );
}

#[test]
fn a_state_file_cut_short_or_foreign_is_corrupted() {
    let sealer = Sealer::create(None).unwrap();
    let key = sealer.stored_key().unwrap().to_vec();
    let error = |b: &[u8]| match Sealer::open(b, None, |_| Some(key.clone())) {
        Ok(_) => panic!("{} bytes opened", b.len()),
        Err(e) => e.to_string(),
    };
    // sealing nothing leaves the header, the nonce and the tag alone
    let empty = sealer.seal(Vec::new());
    let other = OtherVersion.to_string();
    assert_eq!(error(&empty), other, "long enough to decrypt");
    assert_eq!(error(&empty[..empty.len() - 1]), "state file corrupted");
    assert_eq!(error(&[]), "state file corrupted");
    let mut foreign = empty;
    foreign[0] ^= 1;
    assert_eq!(error(&foreign), "state file corrupted");
}

#[test]
fn a_profile_of_another_version_is_not_corrupted() {
    let sealer = Sealer::create(Some("horse")).unwrap();
    let (mut state, _) = sealer.save(&Pages::default(), &mut State::new(0)).unwrap();
    let error = |b: &[u8]| match Sealer::open(b, None, |_| None) {
        Ok(_) => panic!("opened"),
        Err(e) => format!("{e:#}"),
    };
    assert_eq!(error(&state), Locked::NeedsPassphrase.to_string());
    for version in [formats::FIRST - 1, state[4] + 1] {
        state[4] = version;
        assert!(OtherVersion::is(&error(&state)), "before any passphrase");
    }
    assert!(!OtherVersion::is("state file corrupted"));
}

#[test]
fn locks_are_told_apart_from_other_errors() {
    assert_eq!(
        Locked::of("wrong passphrase"),
        Some(Locked::WrongPassphrase)
    );
    assert_eq!(
        Locked::of(&Locked::NeedsPassphrase.to_string()),
        Some(Locked::NeedsPassphrase)
    );
    assert_eq!(Locked::of("state file corrupted"), None);
    assert_eq!(Locked::of("not the wrong passphrase"), None);
}

#[test]
fn a_relay_keeps_its_pins_unless_given_new_ones() {
    let mut st = State::new(0);
    assert!(st.use_relay("").is_err());
    let pin = "01".repeat(32);
    assert_eq!(st.use_relay(&format!("a:1#{pin}")).unwrap().pins, [[1; 32]]);
    assert_eq!(st.use_relay(" a:1 ").unwrap().pins, [[1; 32]]);
    let r = st.use_relay(&format!("a:1#{}", "02".repeat(32))).unwrap();
    assert_eq!(r.pins, [[2; 32]]);
    let r = st.use_relay("b:2").unwrap();
    assert_eq!((r.addr.as_str(), r.pins.len()), ("b:2", 0));
}

#[test]
fn the_address_of_a_page_does_not_move_a_profile() {
    let pin = |n: &str| n.repeat(32);
    let mut st = State::new(0);
    st.start_on(&format!("a:1#{}", pin("01")), true).unwrap();
    assert_eq!(st.relay.as_ref().unwrap().addr, "a:1", "a new profile");
    st.start_on("b:2", true).unwrap();
    st.start_on(&format!("b:2#{}", pin("03")), true).unwrap();
    let r = st.relay.clone().unwrap();
    assert_eq!((r.addr.as_str(), r.pins), ("a:1", vec![[1; 32]]));
    // the same relay, with its certificates of today
    st.start_on(&format!("a:1#{}", pin("02")), true).unwrap();
    assert_eq!(st.relay.as_ref().unwrap().pins, [[2; 32]]);
    assert!(st.start_on("", true).is_err());
    // the desktop app is told by its user
    st.start_on("b:2", false).unwrap();
    assert_eq!(st.relay.as_ref().unwrap().addr, "b:2");
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn message(id: u8, attachment: Option<AttachmentView>) -> MessageView {
    MessageView {
        id: [id; 16],
        conv: ConvId::Direct([9; 32]),
        channel: None,
        from: [9; 32],
        body: format!("m{id}"),
        ts: 1000 + u64::from(id),
        outgoing: id.is_multiple_of(2),
        status: crate::api::MessageStatus::Sent,
        attachment,
        reply: None,
        edited: false,
        reactions: Vec::new(),
        pin: None,
        read_by: Vec::new(),
        expires: None,
        call: None,
        preview: None,
        forwarded: false,
        removed: None,
        given: None,
        parts: None,
    }
}

#[test]
fn attachments_survive_a_save() {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    let a = AttachmentView {
        name: "cat.png".into(),
        mime: "image/png".into(),
        size: 1234,
        dims: Some((640, 480)),
        duration_ms: None,
    };
    let f = FileRef {
        parts: vec![Part {
            blob: [3; 16],
            key: [4; 32],
        }],
        size: 1234,
        name: a.name.clone(),
        mime: a.mime.clone(),
        dims: a.dims,
        duration_ms: None,
    };
    st.push_history(message(1, Some(a.clone()))); // uploaded
    st.push_history(message(2, Some(a.clone()))); // upload never finished
    st.push_history(message(3, None));
    st.files.insert([1; 16], f);
    st.voice.noise_suppression = false;
    st.devices.input = Some(crate::api::AudioDevice {
        id: "alsa:hw:1,0".into(),
        name: "USB Microphone".into(),
    });
    s.save(&mut st).unwrap();
    drop(s);
    let (_s, loaded) = Storage::open(&dir, None, 0).unwrap();
    let h = &loaded.history[&ConvId::Direct([9; 32])];
    assert_eq!(h[0].attachment.as_ref(), Some(&a));
    assert_eq!(h[1].attachment.as_ref(), Some(&a));
    assert_eq!(h[2].attachment, None);
    assert_eq!(loaded.files, st.files);
    assert_eq!((loaded.voice, &loaded.devices), (st.voice, &st.devices));
    std::fs::remove_dir_all(dir).ok();
}

/// The files of random keys.
fn keys(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let files = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
    files
        .filter(|f| f.extension().is_some_and(|e| e == "key"))
        .collect()
}

/// Whatever step a save is cut before, the next start finds the last state
/// saved or the new one, whole, and it can be saved again.
#[test]
fn a_save_cut_anywhere_leaves_the_last_one_or_the_new_one() {
    // the passphrase before, and the one set, if any; it takes long to
    // derive a key
    for (old, set) in [
        (None, None),
        (None, Some(None)),
        (None, Some(Some("new"))),
        (Some("old"), Some(None)),
    ] {
        for n in 0.. {
            let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
            let (mut s, mut st) = Storage::open(&dir, old, 0).unwrap();
            for conv in [A, B] {
                let m = message(1, None);
                st.push_history(MessageView { conv, ..m });
            }
            s.save(&mut st).unwrap();
            st.display_name = "new".into();
            st.push_history(MessageView {
                conv: A,
                ..message(2, None)
            });
            if let Some(p) = set {
                s.set_passphrase(p).unwrap();
            }
            cut::before(n);
            let saved = s.save(&mut st).is_ok();
            let whole = cut::left() > 0;
            cut::before(usize::MAX);
            drop(s);
            let opened = Storage::open(&dir, set.unwrap_or(old), 0);
            let (mut s, mut st) = opened
                .or_else(|_| Storage::open(&dir, old, 0))
                .unwrap_or_else(|e| panic!("{old:?} to {set:?}, step {n}: {e:#}"));
            let of = |c| st.history[&c].iter().map(|m| m.id[0]).collect::<Vec<_>>();
            let new = st.display_name == "new";
            let a = if new { vec![1, 2] } else { vec![1] };
            assert_eq!((of(A), of(B)), (a, vec![1]), "{old:?} to {set:?}, step {n}");
            assert!(new || !saved, "it said it was saved");
            // what the cut left is gone
            assert_eq!(pages(&dir).len(), 2);
            assert_eq!(keys(&dir).len(), usize::from(!s.sealer.has_passphrase()));
            s.save(&mut st).unwrap();
            std::fs::remove_dir_all(dir).ok();
            if whole {
                assert!(saved && new && n > 5, "{n} steps");
                break;
            }
        }
    }
}

/// A profile saved with a message in each of two conversations.
fn two_conversations() -> (std::path::PathBuf, Storage, State) {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    for conv in [A, B] {
        let m = message(1, None);
        st.push_history(MessageView { conv, ..m });
    }
    s.save(&mut st).unwrap();
    (dir, s, st)
}

const A: ConvId = ConvId::Direct([1; 32]);
const B: ConvId = ConvId::Group([2; 16]);

fn pages(dir: &std::path::Path) -> BTreeSet<std::path::PathBuf> {
    let files = std::fs::read_dir(dir.join("history")).unwrap();
    files.map(|f| f.unwrap().path()).collect()
}

/// The messages of A and of B, as the next start finds them.
fn opened(dir: &std::path::Path) -> [Option<Vec<u8>>; 2] {
    let (_s, st) = Storage::open(dir, None, 0).unwrap();
    [A, B].map(|c| Some(st.history.get(&c)?.iter().map(|m| m.id[0]).collect()))
}

#[test]
fn a_save_writes_only_the_conversations_that_changed() {
    let (dir, mut s, mut st) = two_conversations();
    let first = pages(&dir);
    assert_eq!(first.len(), 2);
    st.display_name = "alice".into();
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir), first, "no message changed");

    st.push_history(MessageView {
        conv: A,
        ..message(2, None)
    });
    s.save(&mut st).unwrap();
    let second = pages(&dir);
    assert_eq!((second.len(), second.intersection(&first).count()), (2, 1));

    // neither a new start nor a new passphrase writes them again
    drop(s);
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    s.set_passphrase(Some("")).unwrap();
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir), second);

    st.forget(&A);
    s.save(&mut st).unwrap();
    let third = pages(&dir);
    assert_eq!((third.len(), third.intersection(&first).count()), (1, 1));
    drop(s);
    assert_eq!(opened(&dir), [None, Some(vec![1])]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn many_sessions_are_saved_apart_where_they_changed() {
    let (dir, mut s, mut st) = two_conversations();
    let us = Identity::from_secret(&st.identity).unwrap();
    let meet = |st: &mut State| {
        let (id, keys) = (Identity::generate(), PrekeyStore::new(0));
        let bundle = PrekeyBundle {
            key: id.key().clone(),
            signed_prekey: keys.signed_prekey(&id),
            one_time: None,
        };
        st.sessions.start(&us, &bundle).unwrap()
    };
    let mut peers: Vec<_> = (0..PEERS).map(|_| meet(&mut st)).collect();
    s.save(&mut st).unwrap();
    let few = pages(&dir);
    assert_eq!(few.len(), 2, "they are in the state");
    peers.push(meet(&mut st));
    s.save(&mut st).unwrap();
    let all = pages(&dir);
    let shelves = st.sessions.shelves().count();
    assert_eq!(all.len(), 2 + shelves);
    assert_eq!(st.sessions.len(), PEERS + 1, "and in memory still");

    // each change writes one page again, also after a new start
    drop(s);
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    assert!(peers.iter().all(|p| st.sessions.has_session(p)));
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir), all);
    let mut before = all;
    let changes: [fn(&mut State, &IdentityKey); 3] = [
        |st, p| drop(st.sessions.seal(p, b"hello").unwrap()),
        |st, p| {
            let handshake = st.sessions.handshake(p).unwrap();
            st.sessions.handshake_kept(p, handshake, 1);
        },
        |st, _| st.sessions.repeat_handshakes(2),
    ];
    for change in changes {
        change(&mut st, &peers[0]);
        s.save(&mut st).unwrap();
        let now = pages(&dir);
        assert_eq!(now.len(), before.len());
        assert_eq!(now.intersection(&before).count(), now.len() - 1);
        before = now;
    }
    st.sessions.forget(&peers[0]);
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir).len(), 2, "few again");
    drop(s);
    let (_s, st) = Storage::open(&dir, None, 0).unwrap();
    assert!(!st.sessions.has_session(&peers[0]) && st.sessions.has_session(&peers[1]));
    std::fs::remove_dir_all(dir).ok();
}

/// The messages of A, on several pages.
#[test]
fn a_long_conversation_saves_only_the_pages_that_changed() {
    let (dir, mut s, mut st) = two_conversations();
    let say = |st: &mut State, n: usize| {
        st.push_history(MessageView {
            conv: A,
            body: n.to_string(),
            ..message(1, None)
        })
    };
    // the first is there
    (1..3 * PAGE).for_each(|n| say(&mut st, n));
    s.save(&mut st).unwrap();
    let mut before = pages(&dir);
    assert_eq!(before.len(), 3 + 1);
    // how many pages a save adds, and how many go
    let mut saves = |s: &mut Storage, st: &mut State| {
        s.save(st).unwrap();
        let after = pages(&dir);
        let new = after.difference(&before).count();
        let old = before.difference(&after).count();
        before = after;
        (new, old)
    };
    say(&mut st, 3 * PAGE);
    assert_eq!(saves(&mut s, &mut st), (1, 0), "the last one is full");
    say(&mut st, 3 * PAGE + 1);
    assert_eq!(saves(&mut s, &mut st), (1, 1));
    let h = st.history.get_mut(&A).unwrap();
    h.get_mut(PAGE).unwrap().body = "changed".into();
    assert!(h.get_mut(3 * PAGE + 2).is_none());
    assert_eq!(saves(&mut s, &mut st), (1, 1), "the second");
    let h = st.history.get_mut(&A).unwrap();
    assert_eq!(
        h.remove(2 * PAGE - 1).unwrap().body,
        (2 * PAGE - 1).to_string()
    );
    assert!(h.remove(3 * PAGE + 1).is_none());
    assert_eq!(saves(&mut s, &mut st), (1, 1), "the second, shorter");
    assert_eq!(saves(&mut s, &mut st), (0, 0));

    // read again, they are cut the same
    drop(s);
    let (mut s, mut read) = Storage::open(&dir, None, 0).unwrap();
    assert!(read.history[&A].iter().eq(st.history[&A].iter()));
    assert_eq!(read.history[&A][PAGE].body, "changed");
    assert_eq!(saves(&mut s, &mut read), (0, 0));
    let h = read.history.get_mut(&A).unwrap();
    for _ in 0..PAGE {
        h.pop_front();
    }
    assert_eq!(h[0].body, "changed");
    assert_eq!(saves(&mut s, &mut read), (0, 1), "the first is gone");

    // one that is lost costs its messages, not those around it
    std::fs::remove_file(dir.join("history").join(hex(s.page(&A)))).unwrap();
    drop(s);
    let (_s, left) = Storage::open(&dir, None, 0).unwrap();
    let bodies: Vec<_> = left.history[&A].iter().map(|m| m.body.clone()).collect();
    let rest: Vec<_> = (2 * PAGE..3 * PAGE + 2).map(|n| n.to_string()).collect();
    assert_eq!(bodies, rest);
    std::fs::remove_dir_all(dir).ok();
}

/// The ids of the messages taken are saved in the same way, for good.
#[test]
fn a_save_writes_only_the_ids_that_are_new() {
    let dir = std::env::temp_dir().join(format!("clos-store-{}", hex(&random::<8>())));
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    let id = |n: usize| (n as u128 + 1).to_le_bytes();
    let taken = |st: &State| st.seen.ids().iter().copied().collect::<Vec<_>>();
    let mut before = pages(&dir);
    // up to `n` ids: how many pages it adds, and how many go
    let mut upto = |s: &mut Storage, st: &mut State, from: usize, to: usize| {
        (from..to).for_each(|n| assert!(st.mark_seen(id(n))));
        s.save(st).unwrap();
        let after = pages(&dir);
        let new = after.difference(&before).count();
        let old = before.difference(&after).count();
        before = after;
        let (_s, read) = Storage::open(&copy(&dir), None, 0).unwrap();
        assert!(read.seen.consistent());
        assert_eq!(taken(&read), taken(st), "{to}");
        (new, old)
    };
    assert_eq!(upto(&mut s, &mut st, 0, 0), (0, 0));
    assert_eq!(upto(&mut s, &mut st, 0, 1), (1, 0));
    assert_eq!(upto(&mut s, &mut st, 1, 1), (0, 0), "the page is short");
    assert_eq!(upto(&mut s, &mut st, 1, IDS), (1, 1));
    assert_eq!(upto(&mut s, &mut st, IDS, IDS), (0, 0));
    assert_eq!(upto(&mut s, &mut st, IDS, IDS + 1), (1, 0), "it was full");
    assert_eq!(upto(&mut s, &mut st, IDS + 1, 3 * IDS), (2, 1));

    // the oldest go once there are many
    let most = 20_000;
    upto(&mut s, &mut st, 3 * IDS, most);
    assert_eq!(st.seen.ids().len(), most);
    let last = most.div_ceil(IDS) * IDS;
    assert_eq!(
        upto(&mut s, &mut st, most, last),
        (1, 1),
        "from the first page too"
    );
    assert_eq!(taken(&st)[0], id(last - most));
    assert_eq!(upto(&mut s, &mut st, last, last + 1), (1, 0));
    // after a start as well
    drop(s);
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    assert_eq!(upto(&mut s, &mut st, last + 1, last + 2), (1, 1));
    // the first page has nothing left, or all of them
    assert_eq!(upto(&mut s, &mut st, last + 2, most + IDS), (1, 2));
    let all = pages(&dir).len();
    let later = most + IDS;
    assert_eq!(upto(&mut s, &mut st, later, later + 2 * most), (40, all));

    // others take their place, as on a new device
    st.seen = (0..3)
        .map(id)
        .collect::<std::collections::VecDeque<_>>()
        .into();
    assert_eq!(upto(&mut s, &mut st, 3, 4), (1, 40));
    // or go before them
    let before_them = std::iter::once(id(9)).chain((0..4).map(id));
    st.seen = before_them
        .collect::<std::collections::VecDeque<_>>()
        .into();
    assert_eq!(upto(&mut s, &mut st, 4, 5), (1, 1));
    std::fs::remove_dir_all(dir).ok();
}

/// Those of another device come all at once.
#[test]
fn a_whole_conversation_is_cut_in_pages() {
    let (dir, mut s, mut st) = two_conversations();
    let before = pages(&dir).len();
    let all: std::collections::VecDeque<_> = (0..=PAGE as u8).map(|n| message(n, None)).collect();
    st.history.insert(A, all.clone().into());
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir).len(), before + 1);
    drop(s);
    let (_s, read) = Storage::open(&dir, None, 0).unwrap();
    assert!(read.history[&A].iter().eq(&all));
    std::fs::remove_dir_all(dir).ok();
}

/// The profile in `dir`, in another place.
fn copy(dir: &std::path::Path) -> std::path::PathBuf {
    let to = dir.join("copy");
    std::fs::remove_dir_all(&to).ok();
    std::fs::create_dir_all(to.join("history")).unwrap();
    for f in std::fs::read_dir(dir)
        .unwrap()
        .chain(std::fs::read_dir(dir.join("history")).unwrap())
    {
        let f = f.unwrap().path();
        if f.is_file() {
            std::fs::copy(&f, to.join(f.strip_prefix(dir).unwrap())).unwrap();
        }
    }
    to
}

/// Not lost: another start may read it.
#[test]
fn a_page_that_cannot_be_read_stops_the_start() {
    let (dir, s, _) = two_conversations();
    let a = dir.join("history").join(hex(s.page(&A)));
    drop(s);
    let aside = dir.join("aside");
    std::fs::rename(&a, &aside).unwrap();
    std::fs::create_dir(&a).unwrap();
    assert!(Storage::open(&dir, None, 0).is_err());
    std::fs::remove_dir(&a).unwrap();
    std::fs::rename(&aside, &a).unwrap();
    assert_eq!(opened(&dir), [Some(vec![1]), Some(vec![1])]);
    std::fs::remove_dir_all(dir).ok();
}

#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_synced_is_an_error() {
    let dir = std::env::temp_dir();
    assert!(super::disk::sync_dir(&dir).is_ok());
    assert!(super::disk::sync_dir(&dir.join(hex(&random::<8>()))).is_err());
}

fn outgoing() -> Outgoing {
    let m = Message::text([1; 16], 0, String::new());
    Outgoing {
        conv: A,
        channel: None,
        message: m,
        view: AttachmentView {
            name: "a".into(),
            mime: "a/a".into(),
            size: 1,
            dims: None,
            duration_ms: None,
        },
        on_disk: None,
        original: false,
        parts: Vec::new(),
        started: 0,
    }
}

#[test]
fn a_backup_holds_the_messages_and_a_profile_is_no_backup() {
    let (dir, mut s, mut st) = two_conversations();
    st.in_voice
        .insert([1; 16], [(st.me, "general".into())].into());
    st.entered = Some([1; 16]);
    st.uploads.insert([1; 16], outgoing());
    st.saves.insert([1; 16], (A, "b".into()));
    let key = SharedSeal::status(&[1; 32]);
    st.status_given.insert([1; 32], (key, 1));
    st.last_there = 5;
    st.preferences.text_size = 125;
    st.preferences.downloads = Some("here".into());
    st.pass_told.insert([1; 32]);
    let pass = st.pass;
    let backup = st.backup(&BackupKey::new("pass").unwrap(), 0).unwrap();
    s.set_passphrase(Some("pass")).unwrap();
    s.save(&mut st).unwrap();
    let profile = std::fs::read(dir.join("state.clos")).unwrap();
    let e = s.restore(&profile, "pass", &[]).err().unwrap();
    assert!(e.to_string().contains("not a backup"), "{e}");
    let e = s.restore(&backup, "pass", &[st.me]).err().unwrap();
    assert!(e.is::<AlreadyHere>());
    let mut st = s.restore(&backup, "pass", &[[9; 32]]).unwrap();
    assert_eq!([A, B].map(|c| st.history[&c].len()), [1, 1]);
    let gone = st.in_voice.is_empty() && st.entered.is_none();
    assert!(gone, "that was true at the time");
    assert!(st.status_given.is_empty(), "it gives new ones");
    assert_eq!(st.last_there, 0, "it was another device");
    assert_eq!(st.preferences.text_size, 125);
    assert_eq!(st.preferences.downloads, None, "a folder there");
    assert!(st.pass != pass && st.pass_told.is_empty());
    // this device goes on with them
    assert!(st.uploads.is_empty() && st.saves.is_empty());
    s.save(&mut st).unwrap();
    assert_eq!(pages(&dir).len(), 2, "its pages take the place of others");
    std::fs::remove_dir_all(dir).ok();
}

/// A backup that this app did not write may hold anything.
#[test]
fn a_backup_made_by_someone_else_starts_nothing() {
    let (dir, mut s, _) = two_conversations();
    let mut theirs = State::new(0);
    theirs.uploads.insert([1; 16], outgoing());
    theirs.saves.insert([1; 16], (A, "/where/they/like".into()));
    theirs.preferences.downloads = Some("there".into());
    theirs.entered = Some([1; 16]);
    theirs
        .in_voice
        .insert([1; 16], [(theirs.me, "general".into())].into());
    theirs.proxy.mode = crate::api::ProxyMode::Manual;
    let file = postcard::to_allocvec(&(Pages::default(), &theirs)).unwrap();
    let sealer = super::seal::Sealer::create(Some("pass")).unwrap();
    let st = s.restore(&sealer.seal(file), "pass", &[]).unwrap();
    assert!(st.uploads.is_empty() && st.saves.is_empty());
    assert!(st.entered.is_none() && st.in_voice.is_empty() && st.restored);
    assert_eq!(st.preferences.downloads, None);
    assert_eq!(st.proxy, crate::ProxySettings::default());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_save_that_fails_leaves_the_last_one_whole() {
    let (dir, mut s, mut st) = two_conversations();
    let before = pages(&dir);
    st.push_history(MessageView {
        conv: A,
        ..message(2, None)
    });
    // a directory where the state is written first
    std::fs::create_dir(dir.join("state.clos.tmp")).unwrap();
    assert!(s.save(&mut st).is_err());
    assert_eq!(pages(&dir), before, "what it wrote is gone");
    assert_eq!(st.history[&A].len(), 2, "the messages stay in memory");
    drop(s);
    assert_eq!(opened(&dir), [Some(vec![1]), Some(vec![1])]);

    let (mut s, _) = Storage::open(&dir, None, 0).unwrap();
    std::fs::remove_dir(dir.join("state.clos.tmp")).unwrap();
    s.save(&mut st).unwrap();
    drop(s);
    assert_eq!(opened(&dir), [Some(vec![1, 2]), Some(vec![1])]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_damaged_page_costs_only_its_messages() {
    let (dir, s, _) = two_conversations();
    let page = |s: &Storage, c| dir.join("history").join(hex(s.page(&c)));
    let (a, b) = (page(&s, A), page(&s, B));
    drop(s);
    // another page in its place, and one that no state lists
    std::fs::copy(&b, &a).unwrap();
    let stray = dir.join("history").join("stray");
    std::fs::write(&stray, b"x").unwrap();
    assert_eq!(opened(&dir), [None, Some(vec![1])]);
    assert!(!stray.exists());
    std::fs::remove_file(&a).unwrap();
    assert_eq!(opened(&dir), [None, Some(vec![1])]);
    // it can be written again
    let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
    st.push_history(MessageView {
        conv: A,
        ..message(3, None)
    });
    s.save(&mut st).unwrap();
    drop(s);
    assert_eq!(opened(&dir), [Some(vec![3]), Some(vec![1])]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_shorter_history_forgets_the_oldest() {
    let mut st = State::new(0);
    let conv = ConvId::Direct([9; 32]);
    for n in 0..5 {
        st.push_history(message(n, None));
    }
    st.preferences.history = 5;
    assert_eq!(st.trim_history(), []);
    st.preferences.history = 3;
    assert_eq!(st.trim_history(), [conv]);
    let left: Vec<_> = st.history[&conv].iter().map(|m| m.id[0]).collect();
    assert_eq!(left, [2, 3, 4]);
    st.push_history(message(5, None));
    assert_eq!(st.history[&conv].len(), 3);
}

#[test]
fn messages_that_go_take_their_files() {
    let mut st = State::new(0);
    let f = FileRef {
        parts: vec![Part {
            blob: [3; 16],
            key: [4; 32],
        }],
        size: 1,
        name: "a".into(),
        mime: "text/plain".into(),
        dims: None,
        duration_ms: None,
    };
    st.push_history(message(1, None));
    st.files.insert([1; 16], f.clone());
    st.push_history(message(2, None));
    st.files.insert([2; 16], f.clone());
    // the oldest message falls out of the history
    for _ in 2..HISTORY {
        st.push_history(message(3, None));
    }
    assert_eq!(st.files.len(), 2);
    st.push_history(message(3, None));
    assert_eq!(st.files.keys().collect::<Vec<_>>(), [&[2; 16]]);
    assert_eq!(st.history[&ConvId::Direct([9; 32])].len(), HISTORY);
    // a forgotten conversation
    st.files.insert([5; 16], f);
    st.forget(&ConvId::Direct([9; 32]));
    assert!(st.history.is_empty());
    assert_eq!(st.files.keys().collect::<Vec<_>>(), [&[5; 16]]);
}

#[test]
fn request_ids_stay_in_the_lower_half() {
    let mut st = State::new(0);
    st.next_req = 0x7fff_fffe;
    assert_eq!(st.alloc_req(), 0x7fff_fffe);
    assert_eq!(st.alloc_req(), 0x7fff_ffff);
    assert_eq!(st.alloc_req(), 1);
    assert_eq!(st.alloc_req(), 2);
    st.next_req = 0;
    assert_eq!(st.alloc_req(), 1);
    st.next_req = u32::MAX;
    assert_eq!(st.alloc_req(), 0x7fff_ffff);
    assert_eq!(st.alloc_req(), 1);
}

#[test]
fn a_device_takes_the_whole_copy() {
    let mut st = State::new(0);
    // one of each, as a map gives its entries in no set order
    let other = State::new(0);
    let devices = other.own_devices.verify(&other.me).unwrap();
    st.people.insert(other.me, Person { devices });
    st.display_name = "Ada".into();
    st.privacy.requests = false;
    st.picture = Some(Arc::new(vec![1]));
    let text = "Away".into();
    st.status = Some(Status { text, until: None });
    st.sharing.with = Audience::Groups;
    st.receipts = true;
    st.typing = true;
    st.device_names.insert(other.me, "Laptop".into());
    st.blocked.insert(other.me, "Eve".into());
    st.bots.insert(other.me, Vec::new());
    group(&mut st, "a");
    let m = message(1, None);
    let file = FileRef {
        parts: vec![Part {
            blob: [1; 16],
            key: [2; 32],
        }],
        size: 1,
        name: String::new(),
        mime: String::new(),
        dims: None,
        duration_ms: None,
    };
    st.files.insert(m.id, file);
    st.push_history(m);
    st.mark_seen([7; 16]);
    st.in_voice
        .insert([1; 16], [(other.me, "general".into())].into());

    let mut new = State::new(0);
    new.list_sent.insert(other.me, 1);
    new.entered = Some([2; 16]);
    new.bot = Some(Vec::new());
    new.uploads.insert([1; 16], outgoing());
    new.saves.insert([1; 16], (A, "b".into()));
    let key = SharedSeal::status(&[1; 32]);
    new.status_given.insert(other.me, (key.clone(), 1));
    new.status_keys.insert(other.me, key);
    st.passes.insert(other.me, [3; 16]);
    new.left_out.insert(A, 1);
    new.strangers.push_back(other.me);
    new.pass_told.insert(other.me);
    let old = new.pass;
    let said = message(1, None).id;
    assert!(!new.known(&said));
    new.turned_away.insert(other.me);
    new.take_copy(postcard::from_bytes(&st.copy()).unwrap());
    assert!(new.known(&said));
    assert_eq!(new.passes[&other.me], [3; 16]);
    assert!(new.left_out.is_empty() && new.strangers.is_empty());
    assert!(new.pass != old && new.pass_told.is_empty());
    assert!(new.status.is_some() && new.sharing == st.sharing);
    assert!(new.receipts && new.typing);
    assert!(new.copy() == st.copy());
    assert!(new.root.is_none() && new.entered.is_none() && new.bot.is_none());
    assert!(new.list_sent.is_empty(), "nobody knows the new list");
    assert!(new.uploads.is_empty() && new.saves.is_empty());
    let keys = (new.status_given.len(), new.status_keys.len());
    assert_eq!(keys, (0, 0), "those of the identity it had");
    assert!(!new.privacy.requests && new.turned_away.is_empty());
}

#[test]
fn the_copy_for_another_device_has_the_latest_messages_that_fit() {
    let mut st = State::new(0);
    let conv = message(0, None).conv;
    for n in 0..100 {
        let mut m = message(n, None);
        (m.status, m.body) = (MessageStatus::Pending, "x".repeat(100));
        let file = FileRef {
            parts: vec![Part {
                blob: [n; 16],
                key: [n; 32],
            }],
            size: 1,
            name: String::new(),
            mime: String::new(),
            dims: None,
            duration_ms: None,
        };
        st.files.insert(m.id, file);
        st.push_history(m);
    }
    st.mark_seen([7; 16]);
    let open = |copy: &[u8]| postcard::from_bytes::<ProfileCopy>(copy).unwrap();
    let all = st.copy();
    assert_eq!(open(&all).history[&conv].len(), 100);
    let whole = open(&st.copy_within(all.len()));
    assert_eq!(whole.history[&conv].len(), 100);
    let part = open(&st.copy_within(all.len() - 1));
    let kept = &part.history[&conv];
    // half of the most a conversation has, until it fits
    assert_eq!(kept.len(), HISTORY >> 6);
    assert_eq!(kept.last().unwrap().id, message(99, None).id);
    assert_eq!(part.files.len(), kept.len(), "those of its messages");
    assert_eq!(open(&st.copy_within(0)).history[&conv].len(), 0);

    let mut new = State::new(0);
    new.take_copy(part);
    assert_eq!(new.me, st.me);
    let sent = |m: &MessageView| m.status == MessageStatus::Sent;
    assert!(new.history[&conv].iter().all(sent), "by the other device");
    assert!(!new.mark_seen([7; 16]));
}

#[test]
fn nobody_pushes_out_what_others_wrote_in_a_group() {
    let mut st = State::new(0);
    let conv = ConvId::Group(group(&mut st, "g").0);
    let from = |who: u8| MessageView {
        conv,
        from: [who; 32],
        ..message(who, None)
    };
    for _ in 0..HISTORY / 5 {
        st.push_history(from(1));
    }
    for _ in 0..HISTORY * 2 {
        st.push_history(from(2));
    }
    let of = |st: &State, who| {
        let all = st.history[&conv].iter();
        all.filter(|m| m.from == [who; 32]).count()
    };
    assert_eq!(st.history[&conv].len(), HISTORY);
    assert!(of(&st, 1) >= HISTORY / 10);
    // what others write still replaces the oldest
    st.push_history(from(3));
    assert_eq!(of(&st, 3), 1);
}

#[test]
fn a_member_over_their_share_of_a_group_loses_their_own() {
    let share = HISTORY * state::SHARE_OF_MEMBER / 100;
    // the first of all, then the others, then ours: is the first still there?
    let first_stays = |ours: usize| {
        let mut st = State::new(0);
        let conv = ConvId::Group(group(&mut st, "g").0);
        let others = (HISTORY - ours) as u32;
        let from = (0..=others).map(|n| [n.to_be_bytes(), [9; 4]].concat());
        let from = from.chain((0..ours).map(|_| vec![2; 8]));
        for who in from {
            let who = who.repeat(4).try_into().unwrap();
            let m = message(1, None);
            st.push_history(MessageView {
                conv,
                from: who,
                ..m
            });
        }
        st.history[&conv].front().unwrap().from[..4] == [0; 4]
    };
    assert!(!first_stays(share), "within it, the oldest goes");
    assert!(first_stays(share + 1));
    assert!(first_stays(HISTORY - 1));
}

#[test]
fn so_much_waits_for_a_key_and_each_message_counts() {
    let mut st = State::new(0);
    let msg = |who: u8, len: usize| {
        let mut msg = OwnSenderKey::generate()
            .encrypt([who; 16], [who; 32], &[])
            .unwrap();
        msg.ciphertext = vec![0; len];
        PendingGroup {
            msg: tagged(msg, 0),
            ts: 0,
        }
    };
    assert!(st.keep_for_later(msg(1, PENDING_GROUP_BYTES)).is_empty());
    assert_eq!(st.keep_for_later(msg(2, 1)), [[1; 16]]);
    // a message takes room even if nothing is in it
    for _ in 0..PENDING_GROUP_MAX - 1 {
        assert!(st.keep_for_later(msg(1, 0)).is_empty());
    }
    assert_eq!(st.keep_for_later(msg(1, 0)), [[1; 16]]);
}

#[test]
fn who_sends_too_much_ahead_of_their_key_loses_their_own() {
    let mut st = State::new(0);
    let msg = |who: u8, len: usize| PendingGroup {
        msg: tagged(
            OwnSenderKey::generate()
                .encrypt([1; 16], [who; 32], &vec![0; len])
                .unwrap(),
            0,
        ),
        ts: 0,
    };
    st.keep_for_later(msg(1, 10));
    for _ in 0..12 {
        st.keep_for_later(msg(2, 1 << 20));
    }
    let bytes: usize = (st
        .pending_group
        .iter()
        .map(|p| p.msg.message.ciphertext.len()))
    .sum();
    assert!(bytes <= PENDING_GROUP_BYTES);
    assert_eq!(
        st.pending_group.front().unwrap().msg.message.sender,
        [1; 32]
    );
    for _ in 0..PENDING_GROUP_MAX * 2 {
        st.keep_for_later(msg(2, 10));
    }
    assert!(st.pending_group.len() <= PENDING_GROUP_MAX);
    assert_eq!(
        st.pending_group.front().unwrap().msg.message.sender,
        [1; 32]
    );
}

#[test]
fn what_is_pinned_outlives_older_messages() {
    let mut st = State::new(0);
    let conv = ConvId::Direct([1; 32]);
    let by = [1; 32];
    let pin = |on| Some(Pin { on, by, at: 1 });
    let numbered = |i: usize, pin| MessageView {
        conv,
        id: (i as u128).to_be_bytes(),
        pin,
        ..message(1, None)
    };
    let more = MAX_PINS + 1;
    let max = st.history_max();
    for i in 0..max {
        st.push_history(numbered(i, pin(i < MAX_PINS)));
    }
    st.push_history(numbered(max, None));
    let first = |st: &State| u128::from_be_bytes(st.history[&conv][0].id);
    let pinned = |st: &State| st.history[&conv].iter().filter(|m| m.pinned()).count();
    assert_eq!((first(&st), pinned(&st)), (0, MAX_PINS));
    assert_eq!(st.history[&conv].len(), max);
    // more of them than may be are messages like the others
    st.history
        .get_mut(&conv)
        .unwrap()
        .get_mut(more - 1)
        .unwrap()
        .pin = pin(true);
    st.push_history(numbered(max + 1, None));
    assert_eq!((first(&st), pinned(&st)), (1, MAX_PINS));
    // a shorter history too
    st.preferences.history = 60;
    assert_eq!(st.trim_history(), [conv]);
    assert_eq!((first(&st), pinned(&st)), (1, MAX_PINS));
    assert_eq!(st.history[&conv].len(), 60);
}

#[test]
fn a_backup_takes_the_place_of_the_last_one() {
    let dir = std::env::temp_dir().join(format!("clos-backup-{}", hex(&random::<8>())));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("b.clos");
    assert!(write_backup(&dir.join("no folder").join("b"), b"1").is_err());
    for data in [b"1", b"2"] {
        write_backup(&file, data).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), data);
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}
