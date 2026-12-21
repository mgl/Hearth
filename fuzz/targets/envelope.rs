//! Bytes a relay, or a peer inside a valid envelope, sends to a client: the
//! sealed envelopes and the messages they hold.
#![no_main]

use hearth_crypto::Identity;
use hearth_crypto::file::FileCipher;
use hearth_crypto::media::MediaReceiver;
use hearth_crypto::seal::{GroupSeal, open_direct};
use hearth_crypto::sender_key::{GroupKeyStore, GroupMessage, SenderKeyDistribution};
use hearth_crypto::session::{DirectMessage, SessionStore};
use hearth_crypto::x3dh::{PrekeyStore, initiate};
use hearth_proto::{PrekeyBundle, decode};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

static ME: LazyLock<(Identity, PrekeyStore)> =
    LazyLock::new(|| (Identity::generate(), PrekeyStore::new(0)));

fuzz_target!(|data: &[u8]| {
    let (me, prekeys) = &*ME;
    assert!(open_direct(me, data).is_err(), "nobody sealed this");
    assert!(GroupSeal::new(&[1; 32]).open(data).is_err());
    assert!(
        FileCipher::new(&[1; 32], data.len() as u64)
            .open(0, data)
            .is_err()
    );

    if let Ok(m) = decode::<DirectMessage>(data) {
        let from = m.prekey.as_ref().map_or([2; 32], |h| h.identity);
        let opened = SessionStore::default().decrypt(me, &mut prekeys.clone(), &from, &m);
        assert!(opened.is_err());
    }
    if let Ok(bundle) = decode::<PrekeyBundle>(data) {
        assert!(initiate(me, &bundle).is_err(), "a forged signature");
    }

    // a peer chooses its own sender key, down to an invalid signing key
    const KEY: usize = 88;
    if let Some((key, rest)) = data.split_at_checked(KEY)
        && let Ok(key) = decode::<SenderKeyDistribution>(key)
        && let Ok(m) = decode::<GroupMessage>(rest)
    {
        let mut keys = GroupKeyStore::default();
        keys.add(m.sender, &key);
        let _ = keys.decrypt(&m);
    }

    let mut media = MediaReceiver::default();
    media.add_key([0; 32], 0, &[1; 32]);
    assert!(media.open(data).is_err());
});
