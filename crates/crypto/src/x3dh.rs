//! PQXDH key agreement (Signal spec): X3DH with signed and one-time X25519
//! prekeys, plus an ML-KEM-768 key in the signed prekey. The session key
//! depends on both, so recording a session start today and breaking X25519
//! later with a quantum computer is not enough to read it.

use crate::identity::{Identity, IdentityKey, verify, verify_identity_x};
use crate::prims::{KemSecret, XKeyPair, encapsulate, hkdf, random, sha256};
use crate::{CryptoError, Result};
use hearth_proto::{KEM_CIPHERTEXT, OneTimePrekey, PrekeyBundle, SignedPrekey};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::{BTreeMap, VecDeque};
use zeroize::Zeroize;

const SPK_CONTEXT: &[u8] = b"hearth-signed-prekey-v2";
/// Signed prekeys are rotated after this many milliseconds.
pub const SPK_ROTATION_MS: u64 = 7 * 24 * 3600 * 1000;
/// First messages remembered per signed prekey, the oldest forgotten first.
const TAKEN_PER_SPK: usize = 4096;

/// Sent with every message of a session until the responder answers, so the
/// session can be established even if the first message is lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrekeyHeader {
    pub identity: IdentityKey,
    pub identity_x: [u8; 32],
    #[serde(with = "BigArray")]
    pub identity_x_sig: [u8; 64],
    pub ephemeral: [u8; 32],
    pub spk_id: u32,
    pub opk_id: Option<u32>,
    /// ML-KEM ciphertext to the signed prekey's KEM key.
    #[serde(with = "BigArray")]
    pub kem_ct: [u8; KEM_CIPHERTEXT],
}

/// Local prekey secrets.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct PrekeyStore {
    /// Signed prekeys by id (current + previous ones kept for late messages).
    signed: BTreeMap<u32, (XKeyPair, KemSecret, u64)>,
    current_spk: u32,
    one_time: BTreeMap<u32, XKeyPair>,
    next_id: u32,
    /// Ephemeral keys of the first messages taken under each signed
    /// prekey. Without a one-time prekey, nothing else in a first message
    /// is used up: a relay that replays one after its session made way for
    /// newer ones would open that session again.
    taken: BTreeMap<u32, VecDeque<[u8; 32]>>,
}

impl PrekeyStore {
    pub fn new(now: u64) -> Self {
        let mut s = Self {
            next_id: u32::from_be_bytes(random::<4>()) & 0x3fff_ffff,
            ..Default::default()
        };
        s.rotate_signed(now);
        s
    }

    fn alloc_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    pub fn rotate_signed(&mut self, now: u64) {
        let id = self.alloc_id();
        self.signed
            .insert(id, (XKeyPair::generate(), KemSecret::generate(), now));
        self.current_spk = id;
        // keep at most 3 signed prekeys
        while self.signed.len() > 3 {
            let oldest = *self
                .signed
                .iter()
                .min_by_key(|(_, (_, _, t))| *t)
                .unwrap()
                .0;
            self.signed.remove(&oldest);
            self.taken.remove(&oldest);
        }
    }

    pub fn needs_rotation(&self, now: u64) -> bool {
        self.signed
            .get(&self.current_spk)
            .map(|(_, _, t)| now.saturating_sub(*t) > SPK_ROTATION_MS)
            .unwrap_or(true)
    }

    pub fn signed_prekey(&self, identity: &Identity) -> SignedPrekey {
        let (x, kem, _) = &self.signed[&self.current_spk];
        let kem = kem.public();
        let msg = spk_message(self.current_spk, &x.public, &kem);
        SignedPrekey {
            id: self.current_spk,
            key: x.public,
            kem,
            sig: identity.sign(&msg),
        }
    }

    pub fn generate_one_time(&mut self, n: usize) -> Vec<OneTimePrekey> {
        (0..n)
            .map(|_| {
                let id = self.alloc_id();
                let kp = XKeyPair::generate();
                let pk = OneTimePrekey { id, key: kp.public };
                self.one_time.insert(id, kp);
                pk
            })
            .collect()
    }

    /// Drop all local one-time prekeys (e.g. when the server lost its copy).
    pub fn clear_one_time(&mut self) {
        self.one_time.clear();
    }

    pub fn one_time_count(&self) -> usize {
        self.one_time.len()
    }
}

fn spk_message(id: u32, key: &[u8; 32], kem: &[u8]) -> Vec<u8> {
    [SPK_CONTEXT, &id.to_be_bytes(), key, kem].concat()
}

/// Check that `identity` signed `spk` (the relay checks before serving it).
pub fn verify_signed_prekey(identity: &IdentityKey, spk: &SignedPrekey) -> Result<()> {
    verify(identity, &spk_message(spk.id, &spk.key, &spk.kem), &spk.sig)
}

/// Associated data binding both identities to every message of the session.
fn associated_data(initiator: &IdentityKey, responder: &IdentityKey) -> Vec<u8> {
    [b"hearth-ad-v1".as_slice(), initiator, responder].concat()
}

/// `KDF(F || DH1 || DH2 || DH3 [|| DH4] || SS)`, as in PQXDH, salted with
/// the handshake's public values (`transcript`, see [`transcript`]) where
/// the spec salts with zeros: the session key is bound to the identities,
/// the ephemeral key and the ML-KEM ciphertext it came from.
fn derive_sk(dhs: &[[u8; 32]], ss: &[u8; 32], transcript: &[u8; 32]) -> [u8; 32] {
    let mut ikm = Vec::with_capacity(32 * (dhs.len() + 2));
    ikm.extend_from_slice(&[0xffu8; 32]);
    for d in dhs {
        ikm.extend_from_slice(d);
    }
    ikm.extend_from_slice(ss);
    let mut sk = [0u8; 32];
    hkdf(transcript, &ikm, b"hearth-pqxdh-v1", &mut sk);
    ikm.zeroize();
    sk
}

fn transcript(ad: &[u8], h: &PrekeyHeader) -> [u8; 32] {
    sha256(&[b"hearth-pqxdh-transcript-v1", ad, &h.ephemeral, &h.kem_ct])
}

pub struct InitiatorResult {
    pub sk: [u8; 32],
    pub ad: Vec<u8>,
    pub remote_spk: [u8; 32],
    pub header: PrekeyHeader,
}

/// Verify a fetched bundle and run X3DH as initiator.
pub fn initiate(me: &Identity, bundle: &PrekeyBundle) -> Result<InitiatorResult> {
    verify_identity_x(&bundle.identity, &bundle.identity_x, &bundle.identity_x_sig)?;
    let spk = &bundle.signed_prekey;
    verify_signed_prekey(&bundle.identity, spk)?;
    let (kem_ct, mut ss) = encapsulate(&spk.kem)?;
    let ek = XKeyPair::generate();
    let mut dhs = vec![
        me.x.dh(&spk.key)?,
        ek.dh(&bundle.identity_x)?,
        ek.dh(&spk.key)?,
    ];
    if let Some(opk) = &bundle.one_time {
        dhs.push(ek.dh(&opk.key)?);
    }
    let ad = associated_data(&me.public, &bundle.identity);
    let header = PrekeyHeader {
        identity: me.public,
        identity_x: me.x.public,
        identity_x_sig: me.x_sig,
        ephemeral: ek.public,
        spk_id: spk.id,
        opk_id: bundle.one_time.as_ref().map(|o| o.id),
        kem_ct,
    };
    let sk = derive_sk(&dhs, &ss, &transcript(&ad, &header));
    dhs.zeroize();
    ss.zeroize();
    Ok(InitiatorResult {
        sk,
        ad,
        remote_spk: spk.key,
        header,
    })
}

pub struct ResponderResult {
    pub sk: [u8; 32],
    pub ad: Vec<u8>,
    pub spk: XKeyPair,
}

/// Run X3DH as responder. Does *not* use up anything: the caller must call
/// [`PrekeyStore::consume`] only after the first message authenticated, so
/// forged headers cannot burn prekeys.
pub fn respond(me: &Identity, store: &PrekeyStore, h: &PrekeyHeader) -> Result<ResponderResult> {
    verify_identity_x(&h.identity, &h.identity_x, &h.identity_x_sig)?;
    let (spk, kem, _) = store
        .signed
        .get(&h.spk_id)
        .ok_or(CryptoError::UnknownPrekey)?;
    if store
        .taken
        .get(&h.spk_id)
        .is_some_and(|t| t.contains(&h.ephemeral))
    {
        return Err(CryptoError::Duplicate);
    }
    let mut dhs = vec![
        spk.dh(&h.identity_x)?,
        me.x.dh(&h.ephemeral)?,
        spk.dh(&h.ephemeral)?,
    ];
    if let Some(id) = h.opk_id {
        let opk = store.one_time.get(&id).ok_or(CryptoError::UnknownPrekey)?;
        dhs.push(opk.dh(&h.ephemeral)?);
    }
    let mut ss = kem.decapsulate(&h.kem_ct);
    let ad = associated_data(&h.identity, &me.public);
    let sk = derive_sk(&dhs, &ss, &transcript(&ad, h));
    dhs.zeroize();
    ss.zeroize();
    Ok(ResponderResult {
        sk,
        ad,
        spk: spk.clone(),
    })
}

impl PrekeyStore {
    /// The first message with header `h` authenticated: its one-time
    /// prekey is gone, and the message is never taken again.
    pub fn consume(&mut self, h: &PrekeyHeader) {
        if let Some(id) = h.opk_id {
            self.one_time.remove(&id);
        }
        let taken = self.taken.entry(h.spk_id).or_default();
        taken.push_back(h.ephemeral);
        if taken.len() > TAKEN_PER_SPK {
            taken.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_prekeys_rotate_weekly_and_three_are_kept() {
        assert_eq!(SPK_ROTATION_MS, 604_800_000);
        let mut s = PrekeyStore::new(0);
        assert!(!s.needs_rotation(SPK_ROTATION_MS));
        assert!(s.needs_rotation(SPK_ROTATION_MS + 1));
        let first = s.current_spk;
        for t in 1..=3 {
            s.rotate_signed(t);
            assert_ne!(s.current_spk, first);
        }
        assert_eq!(s.signed.len(), 3);
        assert!(!s.signed.contains_key(&first), "the oldest goes");
        assert!(PrekeyStore::default().needs_rotation(0));
    }

    #[test]
    fn one_time_prekeys_have_distinct_ids() {
        let mut s = PrekeyStore::new(0);
        let keys = s.generate_one_time(5);
        let ids: std::collections::BTreeSet<u32> = keys.iter().map(|k| k.id).collect();
        assert_eq!(ids.len(), 5);
        assert!(!ids.contains(&s.current_spk));
        assert_eq!(s.one_time_count(), 5);
        s.clear_one_time();
        assert_eq!(s.one_time_count(), 0);
    }

    #[test]
    fn first_messages_are_remembered_as_long_as_their_prekey() {
        let mut s = PrekeyStore::new(0);
        let spk = s.current_spk;
        let header = |i: usize| {
            let mut ephemeral = [0; 32];
            ephemeral[..8].copy_from_slice(&(i as u64).to_be_bytes());
            PrekeyHeader {
                identity: [1; 32],
                identity_x: [2; 32],
                identity_x_sig: [3; 64],
                ephemeral,
                spk_id: spk,
                opk_id: None,
                kem_ct: [4; KEM_CIPHERTEXT],
            }
        };
        let taken = |s: &PrekeyStore, i| s.taken[&spk].contains(&header(i).ephemeral);
        for i in 0..=TAKEN_PER_SPK {
            s.consume(&header(i));
        }
        assert_eq!(s.taken[&spk].len(), TAKEN_PER_SPK);
        assert!(!taken(&s, 0), "the oldest goes");
        assert!(taken(&s, 1) && taken(&s, TAKEN_PER_SPK));
        // a one-time prekey goes once its first message is taken
        let opk = s.generate_one_time(1).remove(0);
        s.consume(&PrekeyHeader {
            opk_id: Some(opk.id),
            ..header(0)
        });
        assert_eq!(s.one_time_count(), 0);
        // and the first messages go with their signed prekey
        for t in 1..=3 {
            s.rotate_signed(t);
        }
        assert!(!s.taken.contains_key(&spk));
    }

    #[test]
    fn derivations_depend_on_every_input() {
        let ad = associated_data(&[1; 32], &[2; 32]);
        assert!(ad.starts_with(b"hearth-ad-v1"));
        assert_eq!(ad.len(), 12 + 64);
        assert_ne!(ad, associated_data(&[2; 32], &[1; 32]));
        let (t, other) = (random::<32>(), random::<32>());
        let sk = derive_sk(&[[1; 32], [2; 32], [3; 32]], &[9; 32], &t);
        assert_ne!(sk, [0; 32]);
        assert_ne!(sk, [1; 32]);
        assert_ne!(sk, derive_sk(&[[1; 32], [2; 32]], &[9; 32], &t));
        assert_ne!(sk, derive_sk(&[[1; 32], [2; 32], [4; 32]], &[9; 32], &t));
        assert_ne!(sk, derive_sk(&[[1; 32], [2; 32], [3; 32]], &[8; 32], &t));
        assert_ne!(
            sk,
            derive_sk(&[[1; 32], [2; 32], [3; 32]], &[9; 32], &other)
        );
        assert_eq!(sk, derive_sk(&[[1; 32], [2; 32], [3; 32]], &[9; 32], &t));
    }

    #[test]
    fn the_transcript_binds_the_handshake() {
        let h = PrekeyHeader {
            identity: [1; 32],
            identity_x: [2; 32],
            identity_x_sig: [3; 64],
            ephemeral: random(),
            spk_id: 1,
            opk_id: None,
            kem_ct: [4; KEM_CIPHERTEXT],
        };
        let ad = associated_data(&[1; 32], &[5; 32]);
        let t = transcript(&ad, &h);
        assert_eq!(t, transcript(&ad, &h.clone()));
        let other_ephemeral = PrekeyHeader {
            ephemeral: random(),
            ..h.clone()
        };
        assert_ne!(t, transcript(&ad, &other_ephemeral));
        let other_ct = PrekeyHeader {
            kem_ct: [6; KEM_CIPHERTEXT],
            ..h.clone()
        };
        assert_ne!(t, transcript(&ad, &other_ct));
        assert_ne!(t, transcript(&associated_data(&[5; 32], &[1; 32]), &h));
    }
}
