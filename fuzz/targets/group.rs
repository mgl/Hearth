//! A member's messages to a group, through a relay that reorders, repeats,
//! drops and alters them, while the member changes its sender key: each is
//! read at most once and as it was written.
#![no_main]

use clos_crypto::sender_key::{GroupKeyStore, OwnSenderKey, SenderKeyDistribution, Tagged};
use clos_proto::{decode, encode};
use libfuzzer_sys::fuzz_target;

const GROUP: [u8; 16] = [3; 16];
const SENDER: [u8; 32] = [1; 32];
const READER: [u8; 32] = [2; 32];

struct Sent {
    message: Tagged,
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
                let message = own.encrypt(GROUP, SENDER, &text).expect("a new chain");
                let tag = own.taggers(&message)(&READER).tag(&READER);
                sent.push(Sent {
                    message: Tagged { message, tag },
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
                if let Ok(text) = reader.decrypt(&READER, &message) {
                    assert_eq!(message, sent.message, "a forged message was read");
                    assert!(!sent.read, "read twice");
                    assert_eq!(text, sent.text);
                    sent.read = true;
                }
            }
        }
    }
});
