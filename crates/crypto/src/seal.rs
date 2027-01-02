//! Sealed envelopes: the outer layer of everything the relay carries.
//!
//! Inside a sealed envelope are the Double Ratchet header, the handshake of a
//! first message, and the group, sender and counters of a group message. The
//! relay sees none of them, nor who sent the envelope: only random-looking
//! bytes, their length and their recipients.
//!
//! * The first envelopes to someone ([`seal_first`]) are sealed to their
//!   signed prekey, with X25519 and ML-KEM-768 together: opening one takes
//!   breaking both. They only hide what they hold. Who sent it is proved
//!   inside, by the signature of the handshake ([`crate::x3dh`]).
//! * The later ones ([`SharedSeal`]) are sealed under a key that both ends
//!   derived from the session, and those of a group under one derived from
//!   the group secret, which only members know. These keys never went through
//!   X25519 alone, so a quantum computer learns nothing from them either. A
//!   short tag, keyed and different for every envelope, lets the recipient
//!   find the key without trying each.

use crate::prims::{Aead, KemSecret, XKeyPair, encapsulate, hkdf, hmac256, random, same, sha256};
use crate::{CryptoError, Result};
use clos_proto::{KEM_CIPHERTEXT, KEM_PUBLIC};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

const FIRST_INFO: &[u8] = b"hearth-seal-first-v2";
const GROUP: &[u8] = b"hearth-seal-group-v2";
const STATUS: &[u8] = b"hearth-seal-status-v1";
const SESSION: &[u8] = b"hearth-seal-session-v2";
const TAG: usize = 16;
const NONCE: usize = 12;
const HINT: usize = 8;
/// The ephemeral key and the ML-KEM ciphertext.
const FIRST_HEAD: usize = 32 + KEM_CIPHERTEXT;
/// Bytes [`seal_first`] adds to what it seals.
pub const FIRST_OVERHEAD: usize = FIRST_HEAD + TAG;
/// Bytes a [`SharedSeal`] adds to what it seals.
pub const SHARED_OVERHEAD: usize = NONCE + HINT + TAG;

/// The key and nonce of one envelope: both exchanges make them, with all
/// that went into these.
fn first_key(dh: &[u8; 32], ss: &[u8; 32], head: &[u8], x: &[u8; 32]) -> (Aead, [u8; NONCE]) {
    let mut ikm = [0u8; 64];
    ikm[..32].copy_from_slice(dh);
    ikm[32..].copy_from_slice(ss);
    let mut okm = [0u8; 32 + NONCE];
    hkdf(&sha256(&[head, x]), &ikm, FIRST_INFO, &mut okm);
    let key = Aead::new(okm.first_chunk().unwrap());
    let nonce = *okm.last_chunk().unwrap();
    ikm.zeroize();
    okm.zeroize();
    (key, nonce)
}

/// Seal `inner` to whoever has the secrets of `x` and `kem`.
pub fn seal_first(x: &[u8; 32], kem: &[u8; KEM_PUBLIC], inner: &[u8]) -> Result<Vec<u8>> {
    let eph = XKeyPair::generate();
    let mut dh = eph.dh(x)?;
    let (ct, mut ss) = encapsulate(kem)?;
    let mut out = Vec::with_capacity(FIRST_OVERHEAD + inner.len());
    out.extend_from_slice(&eph.public);
    out.extend_from_slice(&ct);
    let (key, nonce) = first_key(&dh, &ss, &out, x);
    dh.zeroize();
    ss.zeroize();
    let mut body = inner.to_vec();
    key.seal(nonce, &out, &mut body);
    out.extend_from_slice(&body);
    Ok(out)
}

/// Open an envelope sealed to these keys.
pub fn open_first(x: &XKeyPair, kem: &KemSecret, sealed: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() < FIRST_OVERHEAD {
        return Err(CryptoError::Malformed);
    }
    let (head, body) = sealed.split_at(FIRST_HEAD);
    let (eph, ct) = head.split_first_chunk::<32>().unwrap();
    let mut dh = x.dh(eph)?;
    let mut ss = kem.decapsulate(ct.try_into().unwrap());
    let (key, nonce) = first_key(&dh, &ss, head, &x.public);
    dh.zeroize();
    ss.zeroize();
    key.open_to_vec(nonce, head, body)
}

/// Seals for those who know a secret: the members of a group, or both ends
/// of a session.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct SharedSeal {
    key: [u8; 32],
    hint: [u8; 32],
}

impl SharedSeal {
    pub fn group(secret: &[u8; 32]) -> Self {
        Self::new(secret, GROUP)
    }

    /// With a key that one device gave another, for its status alone.
    pub fn status(secret: &[u8; 32]) -> Self {
        Self::new(secret, STATUS)
    }

    pub(crate) fn session(secret: &[u8; 32]) -> Self {
        Self::new(secret, SESSION)
    }

    fn new(secret: &[u8; 32], of: &[u8]) -> Self {
        Self {
            key: hmac256(secret, &[of, b" key"].concat()),
            hint: hmac256(secret, &[of, b" hint"].concat()),
        }
    }

    fn hint_of(&self, nonce: &[u8]) -> [u8; HINT] {
        hmac256(&self.hint, nonce)[..HINT].try_into().unwrap()
    }

    pub fn seal(&self, inner: &[u8]) -> Vec<u8> {
        let nonce = random::<NONCE>();
        let mut out = Vec::with_capacity(SHARED_OVERHEAD + inner.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&self.hint_of(&nonce));
        let mut body = inner.to_vec();
        Aead::new(&self.key).seal(nonce, &out, &mut body);
        out.extend_from_slice(&body);
        out
    }

    /// Whether `sealed` was probably sealed with this (a false positive is a
    /// 2^-64 chance, and [`SharedSeal::open`] then fails).
    pub fn matches(&self, sealed: &[u8]) -> bool {
        sealed.len() >= SHARED_OVERHEAD
            && same(
                &self.hint_of(&sealed[..NONCE]),
                &sealed[NONCE..NONCE + HINT],
            )
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < SHARED_OVERHEAD {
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

    fn keys() -> (XKeyPair, KemSecret) {
        (XKeyPair::generate(), KemSecret::generate())
    }

    /// Every version of the app must derive the same.
    #[test]
    fn the_nonce_of_a_first_envelope_follows_its_key() {
        let (_, nonce) = first_key(&[1; 32], &[2; 32], b"head", &[3; 32]);
        let ikm = [[1; 32], [2; 32]].concat();
        let mut okm = [0; 44];
        hkdf(&sha256(&[b"head", &[3; 32]]), &ikm, FIRST_INFO, &mut okm);
        assert_eq!(nonce, okm[32..]);
    }

    #[test]
    fn a_first_envelope_opens_with_both_keys() {
        let (x, kem) = keys();
        let sealed = seal_first(&x.public, &kem.public(), b"hello").unwrap();
        assert_eq!(sealed.len(), FIRST_OVERHEAD + 5);
        assert_eq!(FIRST_OVERHEAD, 1136);
        assert_eq!(open_first(&x, &kem, &sealed).unwrap(), b"hello");
        // nothing in it repeats
        let again = seal_first(&x.public, &kem.public(), b"hello").unwrap();
        assert_ne!(sealed[..32], again[..32]);
        assert_ne!(sealed[32..FIRST_HEAD], again[32..FIRST_HEAD]);
        // each half of the exchange counts
        let (x2, kem2) = keys();
        for (x, kem) in [(&x2, &kem), (&x, &kem2)] {
            assert_eq!(open_first(x, kem, &sealed), Err(CryptoError::Decrypt));
        }
        let empty = seal_first(&x.public, &kem.public(), b"").unwrap();
        assert_eq!(open_first(&x, &kem, &empty).unwrap(), b"");
        let short = &empty[..FIRST_OVERHEAD - 1];
        assert_eq!(open_first(&x, &kem, short), Err(CryptoError::Malformed));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn any_change_to_a_first_envelope_is_detected() {
        let (x, kem) = keys();
        let sealed = seal_first(&x.public, &kem.public(), b"hello").unwrap();
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            assert!(open_first(&x, &kem, &t).is_err(), "byte {i}");
        }
    }

    #[test]
    fn shared_round_trip_and_hint() {
        let secret = random::<32>();
        let g = SharedSeal::group(&secret);
        let other = SharedSeal::group(&random::<32>());
        let sealed = g.seal(b"to the group");
        assert_eq!(sealed.len(), SHARED_OVERHEAD + 12);
        assert_eq!(SHARED_OVERHEAD, 36);
        assert!(g.matches(&sealed));
        assert!(SharedSeal::group(&secret).matches(&sealed));
        assert!(!other.matches(&sealed));
        assert!(!SharedSeal::session(&secret).matches(&sealed));
        assert!(SharedSeal::session(&secret).open(&sealed).is_err());
        assert_eq!(g.open(&sealed).unwrap(), b"to the group");
        assert!(other.open(&sealed).is_err());
        // envelopes of the same group cannot be linked by their hint
        let again = g.seal(b"to the group");
        assert_ne!(sealed[..NONCE + HINT], again[..NONCE + HINT]);
        assert!(!g.matches(&sealed[..SHARED_OVERHEAD - 1]));
        assert!(g.matches(&sealed[..SHARED_OVERHEAD]));
        assert_eq!(
            g.open(&sealed[..SHARED_OVERHEAD - 1]),
            Err(CryptoError::Malformed)
        );
        assert_eq!(g.open(&g.seal(b"")).unwrap(), b"");
    }

    #[test]
    fn any_change_to_a_shared_envelope_is_detected() {
        let g = SharedSeal::session(&random::<32>());
        let sealed = g.seal(b"to the other end");
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            assert!(g.open(&t).is_err(), "byte {i}");
        }
    }
}
