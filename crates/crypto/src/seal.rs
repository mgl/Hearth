//! Sealed envelopes: the outer layer of everything the relay carries.
//!
//! Inside a sealed envelope are the Double Ratchet header, the X3DH header
//! of a first message, and the group, sender and counters of a group
//! message. The relay sees none of them, nor who sent the envelope: only
//! random-looking bytes, their length and their recipients.
//!
//! * Direct envelopes are sealed to the recipient's X25519 identity key. An
//!   ephemeral key hides the sender's identity; a second exchange with the
//!   sender's own X25519 identity key authenticates it, so the recipient
//!   learns who sent the envelope and that nobody else could have.
//! * Group envelopes are sealed under a key derived from the group secret,
//!   which only members know. A short tag, keyed and different for every
//!   envelope, lets a member find the group without trying every key.

use crate::identity::{Identity, IdentityKey, verify_identity_x};
use crate::prims::{Aead, XKeyPair, hkdf, hmac256, random};
use crate::{CryptoError, Result};
use zeroize::Zeroize;

const DIRECT_INFO: &[u8] = b"hearth-seal-direct-v1";
const DIRECT_SENDER_INFO: &[u8] = b"hearth-seal-direct-v1 sender";
const GROUP_KEY_INFO: &[u8] = b"hearth-seal-group-v1 key";
const GROUP_HINT_INFO: &[u8] = b"hearth-seal-group-v1 hint";
/// Sender identity, its X25519 key and the signature binding the two.
const SENDER_LEN: usize = 32 + 32 + 64;
const TAG: usize = 16;
const NONCE: usize = 12;
const HINT: usize = 8;
/// A [`OneKey`]: an AES-256 key and its nonce.
const ONE_KEY: usize = 32 + NONCE;
/// Bytes a direct envelope adds to what it seals.
pub const DIRECT_OVERHEAD: usize = 32 + SENDER_LEN + 2 * TAG;
/// Bytes a group envelope adds to what it seals.
pub const GROUP_OVERHEAD: usize = NONCE + HINT + TAG;

/// What a direct envelope holds once opened. The sender is authenticated:
/// only the holder of `sender_x`, which `sender` signed, could have sealed it.
#[derive(Debug, PartialEq, Eq)]
pub struct Opened {
    pub sender: IdentityKey,
    pub sender_x: [u8; 32],
    pub inner: Vec<u8>,
}

/// A key and nonce that seal a single message, both derived from the
/// exchanges of one envelope.
struct OneKey {
    key: [u8; 32],
    nonce: [u8; NONCE],
}

impl OneKey {
    fn from(okm: &[u8]) -> Self {
        Self {
            key: okm[..32].try_into().unwrap(),
            nonce: okm[32..ONE_KEY].try_into().unwrap(),
        }
    }

    fn seal(&self, aad: &[u8], buf: &mut Vec<u8>) {
        Aead::new(&self.key).seal(self.nonce, aad, buf)
    }

    fn open(&self, aad: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
        Aead::new(&self.key).open_to_vec(self.nonce, aad, ct)
    }
}

impl Drop for OneKey {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

/// The key of the sender block, and the chain that the content key extends.
fn sender_key(dh: &[u8; 32], eph: &[u8; 32], recipient_x: &[u8; 32]) -> (OneKey, [u8; 32]) {
    let mut okm = [0u8; ONE_KEY + 32];
    hkdf(
        &[eph.as_slice(), recipient_x].concat(),
        dh,
        DIRECT_SENDER_INFO,
        &mut okm,
    );
    let key = OneKey::from(&okm);
    let chain = okm[ONE_KEY..].try_into().unwrap();
    okm.zeroize();
    (key, chain)
}

fn content_key(chain: &[u8; 32], dh: &[u8; 32]) -> OneKey {
    let mut okm = [0u8; ONE_KEY];
    hkdf(chain, dh, DIRECT_INFO, &mut okm);
    let key = OneKey::from(&okm);
    okm.zeroize();
    key
}

/// Seal `inner` from `me` to the identity whose X25519 key is `recipient_x`.
pub fn seal_direct(me: &Identity, recipient_x: &[u8; 32], inner: &[u8]) -> Result<Vec<u8>> {
    let eph = XKeyPair::generate();
    let mut dh = eph.dh(recipient_x)?;
    let (k1, mut chain) = sender_key(&dh, &eph.public, recipient_x);
    dh.zeroize();

    let mut out = Vec::with_capacity(DIRECT_OVERHEAD + inner.len());
    out.extend_from_slice(&eph.public);
    let mut sender = Vec::with_capacity(SENDER_LEN + TAG);
    sender.extend_from_slice(&me.public);
    sender.extend_from_slice(&me.x.public);
    sender.extend_from_slice(&me.x_sig);
    k1.seal(&eph.public, &mut sender);
    drop(k1);
    out.extend_from_slice(&sender);

    let mut dh = me.x.dh(recipient_x)?;
    let k2 = content_key(&chain, &dh);
    dh.zeroize();
    chain.zeroize();
    let mut body = inner.to_vec();
    k2.seal(&out, &mut body);
    out.extend_from_slice(&body);
    Ok(out)
}

/// Open a direct envelope sealed to `me`.
pub fn open_direct(me: &Identity, sealed: &[u8]) -> Result<Opened> {
    if sealed.len() < DIRECT_OVERHEAD {
        return Err(CryptoError::Malformed);
    }
    let (head, body) = sealed.split_at(32 + SENDER_LEN + TAG);
    let eph: [u8; 32] = head[..32].try_into().unwrap();
    let mut dh = me.x.dh(&eph)?;
    let (k1, mut chain) = sender_key(&dh, &eph, &me.x.public);
    dh.zeroize();
    let sender = k1.open(&eph, &head[32..]);
    drop(k1);
    let Ok(sender) = sender else {
        chain.zeroize();
        return Err(CryptoError::Decrypt);
    };
    let identity: IdentityKey = sender[..32].try_into().unwrap();
    let sender_x: [u8; 32] = sender[32..64].try_into().unwrap();
    let sig: [u8; 64] = sender[64..].try_into().unwrap();
    let checked = verify_identity_x(&identity, &sender_x, &sig).and_then(|()| me.x.dh(&sender_x));
    let Ok(mut dh) = checked else {
        chain.zeroize();
        return Err(CryptoError::BadSignature);
    };
    let k2 = content_key(&chain, &dh);
    dh.zeroize();
    chain.zeroize();
    let inner = k2.open(head, body);
    Ok(Opened {
        sender: identity,
        sender_x,
        inner: inner?,
    })
}

/// The keys of a group's envelopes, derived from the group secret.
#[derive(Clone)]
pub struct GroupSeal {
    key: [u8; 32],
    hint: [u8; 32],
}

impl Drop for GroupSeal {
    fn drop(&mut self) {
        self.key.zeroize();
        self.hint.zeroize();
    }
}

impl GroupSeal {
    pub fn new(secret: &[u8; 32]) -> Self {
        Self {
            key: hmac256(secret, GROUP_KEY_INFO),
            hint: hmac256(secret, GROUP_HINT_INFO),
        }
    }

    fn hint_of(&self, nonce: &[u8]) -> [u8; HINT] {
        hmac256(&self.hint, nonce)[..HINT].try_into().unwrap()
    }

    pub fn seal(&self, inner: &[u8]) -> Vec<u8> {
        let nonce = random::<NONCE>();
        let mut out = Vec::with_capacity(GROUP_OVERHEAD + inner.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&self.hint_of(&nonce));
        let mut body = inner.to_vec();
        Aead::new(&self.key).seal(nonce, &out, &mut body);
        out.extend_from_slice(&body);
        out
    }

    /// Whether `sealed` is probably one of this group's envelopes (a false
    /// positive is a 2^-64 chance, and [`GroupSeal::open`] then fails).
    pub fn matches(&self, sealed: &[u8]) -> bool {
        sealed.len() >= GROUP_OVERHEAD
            && self.hint_of(&sealed[..NONCE]) == sealed[NONCE..NONCE + HINT]
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < GROUP_OVERHEAD {
            return Err(CryptoError::Malformed);
        }
        let (head, body) = sealed.split_at(NONCE + HINT);
        let nonce: [u8; NONCE] = head[..NONCE].try_into().unwrap();
        Aead::new(&self.key).open_to_vec(nonce, head, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_round_trip_names_the_sender() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let sealed = seal_direct(&alice, &bob.x.public, b"hello").unwrap();
        assert_eq!(sealed.len(), DIRECT_OVERHEAD + 5);
        assert_eq!(DIRECT_OVERHEAD, 192);
        let opened = open_direct(&bob, &sealed).unwrap();
        assert_eq!(
            opened,
            Opened {
                sender: alice.public,
                sender_x: alice.x.public,
                inner: b"hello".to_vec(),
            }
        );
        // nothing of the sender in clear
        assert!(
            !sealed
                .windows(32)
                .any(|w| w == alice.public || w == alice.x.public)
        );
        // a fresh ephemeral key every time
        assert_ne!(
            sealed,
            seal_direct(&alice, &bob.x.public, b"hello").unwrap()
        );
        let empty = seal_direct(&alice, &bob.x.public, b"").unwrap();
        assert_eq!(open_direct(&bob, &empty).unwrap().inner, b"");
    }

    #[test]
    fn only_the_recipient_opens_a_direct_envelope() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let eve = Identity::generate();
        let sealed = seal_direct(&alice, &bob.x.public, b"hello").unwrap();
        assert_eq!(open_direct(&eve, &sealed), Err(CryptoError::Decrypt));
        assert_eq!(open_direct(&alice, &sealed), Err(CryptoError::Decrypt));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn any_change_to_a_direct_envelope_is_detected() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let sealed = seal_direct(&alice, &bob.x.public, b"hello").unwrap();
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            assert!(open_direct(&bob, &t).is_err(), "byte {i}");
        }
        assert_eq!(
            open_direct(&bob, &sealed[..DIRECT_OVERHEAD - 1]),
            Err(CryptoError::Malformed)
        );
        assert!(open_direct(&bob, &sealed[..sealed.len() - 1]).is_err());
    }

    /// The ephemeral key alone does not let anyone claim another identity:
    /// the content key also needs the claimed sender's X25519 secret.
    #[test]
    fn a_direct_envelope_cannot_claim_another_sender() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let mallory = Identity::generate();
        // Mallory seals with her own keys, then swaps in Alice's identity
        let eph = XKeyPair::generate();
        let dh = eph.dh(&bob.x.public).unwrap();
        let (k1, _) = sender_key(&dh, &eph.public, &bob.x.public);
        let mut forged = eph.public.to_vec();
        let mut sender = [alice.public, alice.x.public].concat();
        sender.extend_from_slice(&alice.x_sig);
        k1.seal(&eph.public, &mut sender);
        forged.extend_from_slice(&sender);
        let real = seal_direct(&mallory, &bob.x.public, b"hi").unwrap();
        forged.extend_from_slice(&real[32 + SENDER_LEN + TAG..]);
        assert_eq!(open_direct(&bob, &forged), Err(CryptoError::Decrypt));

        // an X25519 key that the claimed identity did not sign
        let mut sender = [alice.public, mallory.x.public].concat();
        sender.extend_from_slice(&mallory.x_sig);
        k1.seal(&eph.public, &mut sender);
        let mut forged = eph.public.to_vec();
        forged.extend_from_slice(&sender);
        forged.extend_from_slice(&real[32 + SENDER_LEN + TAG..]);
        assert_eq!(open_direct(&bob, &forged), Err(CryptoError::BadSignature));
    }

    /// The sender's identity is under a key only the recipient's X25519
    /// secret gives: another party's exchange with the ephemeral key opens
    /// nothing.
    #[test]
    fn the_sender_is_hidden_from_everyone_but_the_recipient() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let eve = Identity::generate();
        let sealed = seal_direct(&alice, &bob.x.public, b"hello").unwrap();
        let eph: [u8; 32] = sealed[..32].try_into().unwrap();
        let block = &sealed[32..32 + SENDER_LEN + TAG];
        let (right, _) = sender_key(&bob.x.dh(&eph).unwrap(), &eph, &bob.x.public);
        assert!(right.open(&eph, block).is_ok());
        let (k, _) = sender_key(&eve.x.dh(&eph).unwrap(), &eph, &bob.x.public);
        assert!(k.open(&eph, block).is_err());
    }

    /// Even with the ephemeral secret, the content needs the exchange between
    /// the two identity keys: whoever learns an ephemeral key can neither read
    /// that message nor seal one in the sender's name.
    #[test]
    fn the_content_needs_both_identity_keys() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let eve = Identity::generate();
        let sealed = seal_direct(&alice, &bob.x.public, b"hello").unwrap();
        let (head, body) = sealed.split_at(32 + SENDER_LEN + TAG);
        let eph: [u8; 32] = head[..32].try_into().unwrap();
        let (_, chain) = sender_key(&bob.x.dh(&eph).unwrap(), &eph, &bob.x.public);
        let right = content_key(&chain, &bob.x.dh(&alice.x.public).unwrap());
        assert_eq!(right.open(head, body).unwrap(), b"hello");
        let wrong = content_key(&chain, &eve.x.dh(&alice.x.public).unwrap());
        assert!(wrong.open(head, body).is_err());
    }

    #[test]
    fn group_round_trip_and_hint() {
        let secret = random::<32>();
        let g = GroupSeal::new(&secret);
        let other = GroupSeal::new(&random::<32>());
        let sealed = g.seal(b"to the group");
        assert_eq!(sealed.len(), GROUP_OVERHEAD + 12);
        assert_eq!(GROUP_OVERHEAD, 36);
        assert!(g.matches(&sealed));
        assert!(GroupSeal::new(&secret).matches(&sealed));
        assert!(!other.matches(&sealed));
        assert_eq!(g.open(&sealed).unwrap(), b"to the group");
        assert!(other.open(&sealed).is_err());
        // envelopes of the same group cannot be linked by their hint
        let again = g.seal(b"to the group");
        assert_ne!(sealed[..NONCE + HINT], again[..NONCE + HINT]);
        assert!(!g.matches(&sealed[..GROUP_OVERHEAD - 1]));
        assert!(g.matches(&sealed[..GROUP_OVERHEAD]));
        assert_eq!(
            g.open(&sealed[..GROUP_OVERHEAD - 1]),
            Err(CryptoError::Malformed)
        );
        assert_eq!(g.open(&g.seal(b"")).unwrap(), b"");
    }

    #[test]
    fn any_change_to_a_group_envelope_is_detected() {
        let g = GroupSeal::new(&random::<32>());
        let sealed = g.seal(b"to the group");
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            assert!(g.open(&t).is_err(), "byte {i}");
        }
    }
}
