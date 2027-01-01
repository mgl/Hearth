//! Known-answer regression tests: fixed keys in, bytes pinned in
//! `tests/golden/kat.txt`. Identities, safety numbers, message keys and
//! media frames must stay bit-for-bit stable, or users lose their identity,
//! their verified contacts or the ability to talk to older clients. The same
//! vectors hold for the browser backend (RustCrypto); the native one is
//! aws-lc-rs. Re-record only for a deliberate, versioned change:
//! `HEARTH_BLESS=1 cargo test -p hearth-crypto --test known_answers`.

use hearth_crypto::devices::{Device, Root, record_slot};
use hearth_crypto::identity::{Identity, IdentitySecret, verify};
use hearth_crypto::link::LinkCode;
use hearth_crypto::media::{MediaReceiver, MediaSender, OwnKey};
use hearth_crypto::prims::{
    XKeyPair, hkdf, hmac256, open_with_message_key, pad, seal_with_message_key, sha256, unpad,
};
use hearth_crypto::safety::safety_number;
use hearth_crypto::{identity_to_string, parse_identity};
use std::fmt::Write;

fn bytes32(b: u8) -> [u8; 32] {
    std::array::from_fn(|i| b.wrapping_mul(7).wrapping_add(i as u8))
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn identity(seed: u8) -> Identity {
    let secret: IdentitySecret =
        postcard::from_bytes(&postcard::to_allocvec(&(bytes32(seed), [0u8; 32])).unwrap()).unwrap();
    Identity::from_secret(&secret).unwrap()
}

/// ML-DSA signatures are random: one made once must still be valid.
fn still_valid(key: &hearth_proto::PublicKey, msg: &[u8], new: &hearth_proto::Signature) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/signature.bin");
    if std::env::var_os("HEARTH_BLESS").is_some() {
        std::fs::write(path, new.0).unwrap();
    }
    let kept = std::fs::read(path).expect("record with HEARTH_BLESS=1");
    let kept = hearth_proto::Signature(kept.try_into().unwrap());
    verify(key, msg, &kept).expect("a signature from before");
}

fn golden(lines: &[(&str, String)]) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/kat.txt");
    let text: String = lines.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
    if std::env::var_os("HEARTH_BLESS").is_some() {
        std::fs::write(path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(path).expect("record with HEARTH_BLESS=1");
    for (w, g) in want.lines().zip(text.lines()) {
        assert_eq!(g, w, "known answer changed (see the module docs)");
    }
    assert_eq!(text.lines().count(), want.lines().count());
}

#[test]
fn known_answers() {
    let mut l: Vec<(&str, String)> = Vec::new();

    // primitives
    l.push(("sha256", hex(&sha256(&[b"hearth", b" kat"]))));
    l.push(("hmac256", hex(&hmac256(&bytes32(1), b"hearth kat"))));
    let mut okm = [0u8; 42];
    hkdf(&bytes32(2), &bytes32(3), b"hearth kat", &mut okm);
    l.push(("hkdf", hex(&okm)));
    let padded = pad(b"hello", 32);
    assert_eq!(unpad(padded.clone()).unwrap(), b"hello");
    l.push(("pad", hex(&padded)));

    // identities: the key a user shares and their signatures
    let alice = identity(1);
    let bob = identity(2);
    l.push(("identity.public", hex(&alice.public)));
    l.push(("identity.string", identity_to_string(&alice.public)));
    assert_eq!(parse_identity(&alice.id_string()), Some(alice.public));
    let key = postcard::to_allocvec(alice.key()).unwrap();
    l.push(("identity.key_hash", hex(&sha256(&[&key]))));
    let sig = alice.sign(b"hearth kat");
    assert_eq!(verify(alice.key(), b"hearth kat", &sig), Ok(alice.public));
    still_valid(alice.key(), b"hearth kat", &sig);
    l.push(("identity.sig_ed25519", hex(&sig.0[..64])));
    // the secret round-trips through its persisted form
    let again = Identity::from_secret(&alice.to_secret()).unwrap();
    assert_eq!(again.public, alice.public);

    // what two users compare to rule out a man in the middle
    l.push(("safety_number", safety_number(&alice.public, &bob.public)));

    // X25519 agreement, both ways
    let [x, y] = [101, 102].map(|b| XKeyPair::from_secret(bytes32(b)).unwrap());
    let dh = x.dh(&y.public).unwrap();
    assert_eq!(dh, y.dh(&x.public).unwrap());
    l.push(("x25519", hex(&dh)));

    // a ratchet message key sealing a message
    let ct = seal_with_message_key(&bytes32(4), b"aad", b"hello, bob");
    assert_eq!(
        open_with_message_key(&bytes32(4), b"aad", &ct).unwrap(),
        b"hello, bob"
    );
    l.push(("message_key.seal", hex(&ct)));

    // call media: header, counter nonce, AES-256-GCM under the per-epoch key,
    // then the proofs for the others when there are several
    let own = |proofs| OwnKey {
        secret: bytes32(5),
        proofs,
    };
    let mut tx = MediaSender::new(&alice.public, 7, &own(vec![]));
    let mut rx = MediaReceiver::default();
    rx.add_key(alice.public, 7, &own(vec![]).given_to(0));
    let mut pkt = Vec::new();
    tx.seal(b"opus frame 1", &mut pkt);
    assert_eq!(rx.open(&pkt).unwrap().payload, b"opus frame 1");
    l.push(("media.frame1", hex(&pkt)));
    tx.seal_frames(b"opus frames 2-4", 3, &mut pkt);
    let opened = rx.open(&pkt).unwrap();
    assert_eq!(opened.payload, b"opus frames 2-4");
    l.push(("media.frame2", hex(&pkt)));
    let key = own(vec![bytes32(6), bytes32(7)]);
    let mut rx = MediaReceiver::default();
    rx.add_key(alice.public, 7, &key.given_to(1));
    MediaSender::new(&alice.public, 7, &key).seal(b"opus frame 1", &mut pkt);
    assert_eq!(rx.open(&pkt).unwrap().payload, b"opus frame 1");
    l.push(("media.group_frame", hex(&pkt)));

    // an identity on two devices, and where the relay keeps their list
    let root: Root =
        postcard::from_bytes(&postcard::to_allocvec(&(bytes32(1), alice.public)).unwrap()).unwrap();
    let id = root.public();
    let devices = [&bob, &identity(3)].map(Device::of);
    let list = root.sign(2, devices.to_vec()).unwrap();
    let bytes = postcard::to_allocvec(&list).unwrap();
    l.push((
        "devices.list",
        hex(&bytes[..bytes.len() - hearth_proto::SIGNATURE]),
    ));
    let first = bob.owned(&id).public;
    assert_eq!(list.keys().next(), Some(first));
    l.push(("devices.first", hex(&first)));
    l.push(("devices.slot", hex(&record_slot(&id).unwrap())));

    l.push(("devices.writer", hex(&root.record(&list).unwrap().writer)));

    // the code typed on a new device, and where the two meet
    let code = LinkCode::parse("008J4-CT4AN-K7F24-SNAXW-SQFEZ-Y").unwrap();
    l.push(("link.address", hex(&code.address().unwrap().public)));

    golden(&l);
}
