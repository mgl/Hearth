//! Two peers and a relay that reorders, repeats, drops and alters their
//! messages: whatever it does, each message is read at most once and as it
//! was written, and an untouched one is always read.
#![no_main]

use hearth_crypto::Identity;
use hearth_crypto::session::{DirectMessage, SessionStore};
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::{PrekeyBundle, decode, encode};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// A peer keeps three sessions with another: more would drop the oldest,
/// and the messages in flight with it.
const MAX_STARTS: usize = 3;

struct Peer {
    identity: &'static Identity,
    prekeys: PrekeyStore,
    sessions: SessionStore,
}

impl Peer {
    fn new(identity: &'static Identity) -> Self {
        Self {
            identity,
            prekeys: PrekeyStore::new(0),
            sessions: SessionStore::default(),
        }
    }

    fn bundle(&mut self, one_time: bool) -> PrekeyBundle {
        PrekeyBundle {
            identity: self.identity.public,
            identity_x: self.identity.x.public,
            identity_x_sig: self.identity.x_sig,
            signed_prekey: self.prekeys.signed_prekey(self.identity),
            one_time: one_time.then(|| self.prekeys.generate_one_time(1).remove(0)),
        }
    }
}

struct Sent {
    to: usize,
    message: DirectMessage,
    text: Vec<u8>,
    read: bool,
}

static IDENTITIES: LazyLock<[Identity; 2]> =
    LazyLock::new(|| [Identity::generate(), Identity::generate()]);

// Three bytes per step, so that a mutation changes one step and few bytes
// make a long exchange: what to do and by whom, a length or a message, and
// where to alter it.
fuzz_target!(|steps: &[u8]| {
    let mut peers = IDENTITIES.each_ref().map(Peer::new);
    let mut sent: Vec<Sent> = Vec::new();
    let mut starts = 0;
    for &[step, arg, at] in steps.as_chunks().0.iter().take(64) {
        let from = usize::from(step & 1);
        let to = 1 - from;
        match step >> 1 & 7 {
            // start a session, with a one-time prekey or not
            0 if starts < MAX_STARTS => {
                starts += 1;
                let bundle = peers[to].bundle(arg & 1 == 0);
                let me = &mut peers[from];
                me.sessions.start(me.identity, &bundle).unwrap();
            }
            0 => {}
            1 | 2 => {
                let text = vec![sent.len() as u8; usize::from(arg)];
                let peer = &IDENTITIES[to].public;
                if let Ok(message) = peers[from].sessions.encrypt(peer, &text) {
                    sent.push(Sent {
                        to,
                        message,
                        text,
                        read: false,
                    });
                }
            }
            // deliver a message, again or not; one time in five, altered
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
                let from = IDENTITIES[1 - sent.to].public;
                let me = &mut peers[sent.to];
                match me
                    .sessions
                    .decrypt(me.identity, &mut me.prekeys, &from, &message)
                {
                    Ok(text) => {
                        assert!(!sent.read, "read twice");
                        assert_eq!(text, sent.text);
                        sent.read = true;
                    }
                    Err(e) => {
                        let untouched = message == sent.message;
                        assert!(sent.read || !untouched, "lost: {e:?}");
                    }
                }
            }
        }
    }
});
