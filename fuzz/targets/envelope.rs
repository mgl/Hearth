//! Bytes a relay, or a peer inside a valid envelope, sends to a client: the
//! sealed envelopes and the messages they hold.
#![no_main]

use hearth_crypto::Identity;
use hearth_crypto::devices::{SignedDevices, open_record};
use hearth_crypto::file::FileCipher;
use hearth_crypto::link::{LinkCode, Way};
use hearth_crypto::media::{MediaKey, MediaReceiver, ProofKey};
use hearth_crypto::prims::{XKeyPair, random};
use hearth_crypto::ratchet::{Ratchet, RatchetMessage};
use hearth_crypto::seal::SharedSeal;
use hearth_crypto::sender_key::{GroupKeyStore, SenderKeyDistribution, Tagged};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::{PrekeyHeader, PrekeyStore, initiate, respond};
use hearth_proto::{PrekeyBundle, decode};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// The client, and a key it shares with someone.
static ME: LazyLock<(Identity, PrekeyStore, [u8; 32])> =
    LazyLock::new(|| (Identity::generate(), PrekeyStore::new(0), random()));

fuzz_target!(|data: &[u8]| {
    let (me, prekeys, key) = &*ME;
    let opened = SessionStore::default().open(me, &mut prekeys.clone(), data);
    assert!(opened.is_err(), "nobody sealed this");
    assert!(SharedSeal::group(key).open(data).is_err());
    assert!(
        FileCipher::new(key, data.len() as u64)
            .open(0, data)
            .is_err()
    );

    if let Ok(header) = decode::<PrekeyHeader>(data) {
        assert!(respond(me, prekeys, &header).is_err(), "nor this handshake");
    }
    if let Ok(m) = decode::<RatchetMessage>(data) {
        let mut ratchet = Ratchet::init_responder(*key, XKeyPair::generate(), vec![4; 64]);
        assert!(ratchet.decrypt(&m).is_err());
    }
    if let Ok(list) = decode::<SignedDevices>(data) {
        assert!(list.verify(&me.public).is_err(), "nor these devices");
    }
    assert!(open_record(&me.public, data).is_err());
    if let Some(code) = str::from_utf8(data).ok().and_then(LinkCode::parse) {
        assert!(LinkCode::parse(&code.text()) == Some(code.clone()));
        assert!(code.open(Way::Ask, data).is_err());
    }
    if let Ok(bundle) = decode::<PrekeyBundle>(data) {
        assert!(initiate(me, &bundle).is_err(), "a forged signature");
    }

    // a peer chooses its own sender key, and what it says of its messages
    const KEY: usize = 88;
    if let Some((key, rest)) = data.split_at_checked(KEY)
        && let Ok(key) = decode::<SenderKeyDistribution>(key)
        && let Ok(m) = decode::<Tagged>(rest)
    {
        let mut keys = GroupKeyStore::default();
        keys.add(m.message.sender, &key);
        let _ = keys.decrypt(&me.public, &m);
    }

    for of in [0, 2, 31] {
        let proof = (of > 0).then_some(ProofKey {
            key: [2; 32],
            place: of / 2,
            of,
        });
        let mut media = MediaReceiver::default();
        let secret = *key;
        media.add_key(me.public, 0, &MediaKey { secret, proof });
        assert!(media.open(data).is_err());
    }
});
