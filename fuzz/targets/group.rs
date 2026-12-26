//! A member's messages to a group, through a relay that reorders, repeats,
//! drops and alters them, while the member changes its sender key: each is
//! read at most once and as it was written.
#![no_main]

use hearth_crypto::sender_key::{GroupKeyStore, GroupMessage, OwnSenderKey, SenderKeyDistribution};
use hearth_proto::{decode, encode};
use libfuzzer_sys::fuzz_target;

const GROUP: [u8; 16] = [3; 16];
const SENDER: [u8; 32] = [1; 32];
const READER: [u8; 32] = [2; 32];

struct Sent {
    message: GroupMessage,
    text: Vec<u8>,
    read: bool,
}

// Three bytes per step, as in `session`.
fuzz_target!(|steps: &[u8]| {
    let mut own = OwnSenderKey::generate();
    let mut reader = GroupKeyStore::default();
    let mut given: Vec<SenderKeyDistribution> = Vec::new();
    let mut sent: Vec<Sent> = Vec::new();
    for &[step, arg, at] in steps.as_chunks().0.iter().take(64) {
        match step & 7 {
            // a new sender key, as after a member left
            0 => own = OwnSenderKey::generate(),
            1 => {
                let key = own.distribution(GROUP, &READER);
                reader.add(SENDER, &key);
                given.retain(|k| k.chain_id == key.chain_id);
                given.push(key);
            }
            // the same key again, as it was then. Not one from before: a
            // reader keeps two, so it would take an older one for new, but a
            // member sends each key once, over a session that refuses repeats
            2 => {
                if let Some(i) = usize::from(arg).checked_rem(given.len()) {
                    reader.add(SENDER, &given[i]);
                }
            }
            3 | 4 => {
                let text = vec![sent.len() as u8; usize::from(arg)];
                sent.push(Sent {
                    message: own.encrypt(GROUP, SENDER, &[SENDER, READER], &text),
                    text,
                    read: false,
                });
            }
            // deliver a message, again or not; one time in three, altered
            kind => {
                let Some(i) = usize::from(arg).checked_rem(sent.len()) else {
                    continue;
                };
                let sent = &mut sent[i];
                let mut message = sent.message.clone();
                if kind == 7 {
                    let mut bytes = encode(&message).unwrap();
                    let at = usize::from(at) * bytes.len() / 256;
                    bytes[at] ^= 1 << (step >> 5);
                    let Ok(altered) = decode(&bytes) else {
                        continue;
                    };
                    message = altered;
                }
                if let Ok(text) = reader.decrypt(&message) {
                    // our tag covers all but those of the others
                    let tags = message.tags;
                    message.tags = sent.message.tags.clone();
                    assert_eq!(message, sent.message, "a forged message was read");
                    assert_eq!(tags[1], message.tags[1]);
                    assert!(!sent.read, "read twice");
                    assert_eq!(text, sent.text);
                    sent.read = true;
                }
            }
        }
    }
});
