//! The key agreement that starts a session: PQXDH (Signal spec), with a
//! signature where it has long-term X25519 keys.
//!
//! * The session key comes from ephemeral X25519 exchanges with the signed
//!   prekey and a one-time prekey, and from ML-KEM-768 with the signed prekey:
//!   learning it takes breaking both X25519 and ML-KEM.
//! * Each side proves who it is with a hybrid signature ([`crate::identity`]):
//!   the responder signs its prekey, the initiator signs the handshake
//!   (`transcript`). X3DH proves the initiator with an exchange between
//!   long-term X25519 keys, which a quantum computer could fake, as could
//!   whoever stole the responder's keys. The price is that a session's start,
//!   not what is said in it, can be shown to others as signed by who started
//!   it.

use crate::identity::{Identity, IdentityKey, id_of, verify, verify_from};
use crate::prims::{KemSecret, XKeyPair, encapsulate, hkdf, random, sha256};
use crate::seal::open_first;
use crate::{CryptoError, Result};
use hearth_proto::{
    KEM_CIPHERTEXT, OneTimePrekey, PrekeyBundle, PublicKey, Signature, SignedPrekey,
};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::{BTreeMap, VecDeque};
use zeroize::Zeroize;

const HANDSHAKE_CONTEXT: &[u8] = b"hearth-handshake-v1";
const SPK_CONTEXT: &[u8] = b"hearth-signed-prekey-v3";
/// Signed prekeys are rotated after this many milliseconds.
pub const SPK_ROTATION_MS: u64 = 7 * 24 * 3600 * 1000;
/// First messages remembered per signed prekey, the oldest forgotten first.
const TAKEN_PER_SPK: usize = 4096;

/// Sent with every message of a session until the responder answers or the
/// relay keeps one for it, so the session can be established even if the first
/// message is lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrekeyHeader {
    /// Who starts the session.
    pub key: PublicKey,
    pub ephemeral: [u8; 32],
    pub spk_id: u32,
    pub opk_id: Option<u32>,
    /// ML-KEM ciphertext to the signed prekey's KEM key.
    #[serde(with = "BigArray")]
    pub kem_ct: [u8; KEM_CIPHERTEXT],
    /// By `key`, over the handshake.
    pub sig: Signature,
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

    /// The X25519 key of the present signed prekey. Its id does not name it:
    /// a profile and its backup go on from the same one.
    pub fn signed_key(&self) -> [u8; 32] {
        self.signed[&self.current_spk].0.public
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

    /// Open an envelope sealed to one of our signed prekeys: it does not say
    /// which, or the relay would know a first message from others.
    pub(crate) fn open_first(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let mut signed = self.signed.values().rev();
        signed.find_map(|(x, kem, _)| open_first(x, kem, sealed).ok())
    }
}

fn spk_message(id: u32, key: &[u8; 32], kem: &[u8]) -> Vec<u8> {
    [SPK_CONTEXT, &id.to_be_bytes(), key, kem].concat()
}

/// Check that `identity`, whose public key is `key`, signed `spk` (the relay
/// checks before serving it).
pub fn verify_signed_prekey(
    identity: &IdentityKey,
    key: &PublicKey,
    spk: &SignedPrekey,
) -> Result<()> {
    verify_from(
        identity,
        key,
        &spk_message(spk.id, &spk.key, &spk.kem),
        &spk.sig,
    )
}

/// Associated data binding both identities to every message of the session.
fn associated_data(initiator: &IdentityKey, responder: &IdentityKey) -> Vec<u8> {
    [b"hearth-ad-v2".as_slice(), initiator, responder].concat()
}

/// `KDF(F || DH(EK, SPK) [|| DH(EK, OPK)] || SS)`, as in PQXDH, salted with
/// the handshake (see [`transcript`]) where the spec salts with zeros: the
/// session key is bound to all that both sides saw.
fn derive_sk(dhs: &[[u8; 32]], ss: &[u8; 32], transcript: &[u8; 32]) -> [u8; 32] {
    let mut ikm = Vec::with_capacity(32 * (dhs.len() + 2));
    ikm.extend_from_slice(&[0xffu8; 32]);
    for d in dhs {
        ikm.extend_from_slice(d);
    }
    ikm.extend_from_slice(ss);
    let mut okm = [0u8; 32];
    hkdf(transcript, &ikm, b"hearth-pqxdh-v2", &mut okm);
    let sk = okm[..].try_into().unwrap();
    ikm.zeroize();
    okm.zeroize();
    sk
}

/// The hash of the handshake: both identities, the prekeys of the responder
/// and what the initiator made. The signature of the prekeys is of no use in
/// it: they were checked.
fn transcript(
    ad: &[u8],
    spk: &[u8; 32],
    kem: &[u8],
    opk: Option<&[u8; 32]>,
    ephemeral: &[u8; 32],
    kem_ct: &[u8],
) -> [u8; 32] {
    let with = [u8::from(opk.is_some())];
    let opk = opk.map_or(&[][..], |k| k);
    sha256(&[
        b"hearth-pqxdh-transcript-v2",
        ad,
        spk,
        kem,
        &with,
        opk,
        ephemeral,
        kem_ct,
    ])
}

fn handshake_message(transcript: &[u8; 32]) -> Vec<u8> {
    [HANDSHAKE_CONTEXT, transcript].concat()
}

pub struct InitiatorResult {
    pub sk: [u8; 32],
    pub ad: Vec<u8>,
    pub header: PrekeyHeader,
}

/// Verify a fetched bundle and start a session with who published it.
pub fn initiate(me: &Identity, bundle: &PrekeyBundle) -> Result<InitiatorResult> {
    let responder = id_of(&bundle.key);
    let spk = &bundle.signed_prekey;
    verify_signed_prekey(&responder, &bundle.key, spk)?;
    let (kem_ct, mut ss) = encapsulate(&spk.kem)?;
    let ek = XKeyPair::generate();
    let mut dhs = vec![ek.dh(&spk.key)?];
    let opk = bundle.one_time.as_ref();
    if let Some(opk) = opk {
        dhs.push(ek.dh(&opk.key)?);
    }
    let ad = associated_data(&me.public, &responder);
    let opk_key = opk.map(|o| &o.key);
    let t = transcript(&ad, &spk.key, &spk.kem, opk_key, &ek.public, &kem_ct);
    let sk = derive_sk(&dhs, &ss, &t);
    dhs.zeroize();
    ss.zeroize();
    let header = PrekeyHeader {
        key: me.key().clone(),
        ephemeral: ek.public,
        spk_id: spk.id,
        opk_id: opk.map(|o| o.id),
        kem_ct,
        sig: me.sign(&handshake_message(&t)),
    };
    Ok(InitiatorResult { sk, ad, header })
}

pub struct ResponderResult {
    /// Who started the session, proved.
    pub initiator: IdentityKey,
    pub sk: [u8; 32],
    pub ad: Vec<u8>,
    pub spk: XKeyPair,
}

/// Answer the handshake `h`. Does *not* use up anything: the caller must call
/// [`PrekeyStore::consume`] only after the first message authenticated, so
/// forged headers cannot burn prekeys.
pub fn respond(me: &Identity, store: &PrekeyStore, h: &PrekeyHeader) -> Result<ResponderResult> {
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
    let mut dhs = vec![spk.dh(&h.ephemeral)?];
    let mut opk_key = None;
    if let Some(id) = h.opk_id {
        let opk = store.one_time.get(&id).ok_or(CryptoError::UnknownPrekey)?;
        dhs.push(opk.dh(&h.ephemeral)?);
        opk_key = Some(&opk.public);
    }
    let ad = associated_data(&id_of(&h.key), &me.public);
    let t = transcript(
        &ad,
        &spk.public,
        &kem.public(),
        opk_key,
        &h.ephemeral,
        &h.kem_ct,
    );
    let initiator = verify(&h.key, &handshake_message(&t), &h.sig)?;
    let mut ss = kem.decapsulate(&h.kem_ct);
    let sk = derive_sk(&dhs, &ss, &t);
    dhs.zeroize();
    ss.zeroize();
    Ok(ResponderResult {
        initiator,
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
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_signed_key_is_the_one_published() {
        let id = Identity::generate();
        let mut store = PrekeyStore::new(0);
        let first = store.signed_key();
        assert_eq!(first, store.signed_prekey(&id).key);
        store.rotate_signed(1);
        assert_eq!(store.signed_key(), store.signed_prekey(&id).key);
        assert_ne!(store.signed_key(), first);
    }

    fn header(ephemeral: [u8; 32], spk_id: u32) -> PrekeyHeader {
        PrekeyHeader {
            key: PublicKey {
                ed: [1; 32],
                dsa: [2; hearth_proto::DSA_PUBLIC],
                owner: [0; 32],
            },
            ephemeral,
            spk_id,
            opk_id: None,
            kem_ct: [4; KEM_CIPHERTEXT],
            sig: Signature([3; hearth_proto::SIGNATURE]),
        }
    }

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
        let numbered = |i: usize| {
            let mut ephemeral = [0; 32];
            ephemeral[..8].copy_from_slice(&(i as u64).to_be_bytes());
            self::header(ephemeral, spk)
        };
        let taken = |s: &PrekeyStore, i| s.taken[&spk].contains(&numbered(i).ephemeral);
        for i in 0..=TAKEN_PER_SPK {
            s.consume(&numbered(i));
        }
        assert_eq!(s.taken[&spk].len(), TAKEN_PER_SPK);
        assert!(!taken(&s, 0), "the oldest goes");
        assert!(taken(&s, 1) && taken(&s, TAKEN_PER_SPK));
        // a one-time prekey goes once its first message is taken
        let opk = s.generate_one_time(1).remove(0);
        s.consume(&PrekeyHeader {
            opk_id: Some(opk.id),
            ..numbered(0)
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
        assert!(ad.starts_with(b"hearth-ad-v2"));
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
        let ad = associated_data(&[1; 32], &[5; 32]);
        let (a, b) = ([6; 32], [7; 32]);
        let t = transcript(&ad, &a, &[8; 9], Some(&a), &a, &[9; 9]);
        assert_eq!(t, transcript(&ad, &a, &[8; 9], Some(&a), &a, &[9; 9]));
        let swapped = associated_data(&[5; 32], &[1; 32]);
        for other in [
            transcript(&swapped, &a, &[8; 9], Some(&a), &a, &[9; 9]),
            transcript(&ad, &b, &[8; 9], Some(&a), &a, &[9; 9]),
            transcript(&ad, &a, &[7; 9], Some(&a), &a, &[9; 9]),
            transcript(&ad, &a, &[8; 9], Some(&b), &a, &[9; 9]),
            transcript(&ad, &a, &[8; 9], None, &a, &[9; 9]),
            transcript(&ad, &a, &[8; 9], Some(&a), &b, &[9; 9]),
            transcript(&ad, &a, &[8; 9], Some(&a), &a, &[8; 9]),
        ] {
            assert_ne!(t, other);
        }
        let none = transcript(&ad, &a, &[8; 9], None, &a, &[9; 9]);
        let zero = transcript(&ad, &a, &[8; 9], Some(&[0; 32]), &a, &[9; 9]);
        assert_ne!(none, zero, "no key is not a key of zeros");
    }

    /// Whoever has all of Bob's keys still cannot pass for Alice to him: the
    /// handshake is signed, for this responder and these prekeys.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_handshake_is_signed_by_who_starts_it() {
        let (alice, bob, eve) = (
            Identity::generate(),
            Identity::generate(),
            Identity::generate(),
        );
        let mut store = PrekeyStore::new(0);
        let bundle = PrekeyBundle {
            key: bob.key().clone(),
            signed_prekey: store.signed_prekey(&bob),
            one_time: Some(store.generate_one_time(1).remove(0)),
        };
        let ours = initiate(&alice, &bundle).unwrap();
        let theirs = respond(&bob, &store, &ours.header).unwrap();
        assert_eq!((theirs.sk, theirs.ad), (ours.sk, ours.ad));
        assert_eq!(theirs.initiator, alice.public);

        let refused = |me: &Identity, h: &PrekeyHeader| respond(me, &store, h).err();
        let mut claimed = initiate(&eve, &bundle).unwrap().header;
        claimed.key = alice.key().clone();
        assert_eq!(refused(&bob, &claimed), Some(CryptoError::BadSignature));
        // signed for Bob: nobody else takes it, even with the same prekeys
        assert_eq!(refused(&eve, &ours.header), Some(CryptoError::BadSignature));
        let mut changed = ours.header.clone();
        changed.opk_id = None;
        assert_eq!(refused(&bob, &changed), Some(CryptoError::BadSignature));
        changed.opk_id = Some(1 << 31);
        assert_eq!(refused(&bob, &changed), Some(CryptoError::UnknownPrekey));
        let mut changed = ours.header.clone();
        changed.kem_ct[0] ^= 1;
        assert_eq!(refused(&bob, &changed), Some(CryptoError::BadSignature));
        // a bundle whose prekey someone else signed
        let mut bad = bundle.clone();
        bad.key = eve.key().clone();
        assert_eq!(
            initiate(&alice, &bad).err(),
            Some(CryptoError::BadSignature)
        );
    }
}
