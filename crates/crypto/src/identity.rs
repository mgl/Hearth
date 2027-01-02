//! Who someone is: a key pair that signs, made on their device; no account,
//! no phone number, no e-mail.
//!
//! * A signature is two, of the same message: Ed25519 and ML-DSA-44 (FIPS
//!   204). Forging one takes breaking both, so neither a quantum computer nor
//!   a flaw found in the younger ML-DSA is enough.
//! * The ID that people share stands for the public key, which is too long
//!   to be typed: whoever shows a signature shows the key with it, and
//!   [`verify`] says whose it is.
//! * The keys of a device also say whom they belong to ([`Identity::owned`]),
//!   so its ID does too: see [`crate::devices`].
//!
//! # What an ID is
//!
//! An ID is a point of the curve of Ed25519, made from the whole public key:
//!
//! ```text
//! c  = SHA-256(both keys, their owner)
//! t  = SHA-512("hearth-id-v3", A, c), as a number below the order of the curve
//! ID = A + t·G
//! ```
//!
//! where `A` is the Ed25519 key. With the secret number `a` of that key
//! (`A = a·G`), its owner has the secret number of the ID itself, `a + t`:
//! [`crate::devices`] signs with it where the relay keeps the list of the
//! devices, and nobody else can.
//!
//! That an ID stands for one public key rests on the hash and on nothing
//! else. Someone who wants other keys under an ID that exists must find `A'`
//! and `c'` with `A' + SHA-512(A', c')·G = ID`. They choose `A'` and `c'`
//! before they know the hash, and the hash then has to be the one number in
//! about 2^252 that fits: about as hard as finding what hashes to a given
//! value, for a quantum computer too. Computing discrete logarithms does not
//! help: knowing which number each point is leaves the same equation between
//! numbers. And `c'` stands for the ML-DSA key and the owner as a hash does.
//! So a quantum computer that finds `a + t` from an ID can do what
//! [`crate::devices`] says, and still signs nothing as that identity: that
//! takes the ML-DSA key that the ID was made from.
//!
//! The number `a + t` signs nothing itself, and the key made from it in
//! [`crate::devices`] has nonces of its own: what it signs tells nothing of
//! `a`, as each signature is of its own public key too.
//!
//! A public key whose Ed25519 half is no key is the key of nobody: no
//! signature is checked with it. These are the bytes that RFC 8032 does not
//! write for a point of the curve, and the eight points of small order, with
//! which anyone could sign (`curve::point`). [`id_of`] still gives
//! it an ID, a plain hash, so that nothing has to tell such keys from those
//! whose secret half is lost: it is the ID of someone who never signs. So
//! any 32 bytes may be an ID, and those that are no such point are the ID of
//! nobody who signs.

use crate::backend::{DsaSigner, Signer, dsa_verify, ed25519_verify};
use crate::curve::{self, Scalar};
use crate::prims::{hmac256, random, sha256};
use crate::{CryptoError, Result};
use clos_proto::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub use clos_proto::IdentityKey;

const SIGN_CONTEXT: &[u8] = b"hearth-signature-v2";
const KEYS_CONTEXT: &[u8] = b"hearth-keys-v2";
const ID_CONTEXT: &[u8] = b"hearth-id-v2";
const POINT_CONTEXT: &[u8] = b"hearth-id-v3";
const NO_POINT_CONTEXT: &[u8] = b"hearth-id-v3 no point";
const OWNER_CONTEXT: &[u8] = b"hearth-owner-v2";
const ED_SIGNATURE: usize = 64;

pub struct Identity {
    ed: Signer,
    dsa: DsaSigner,
    secret: IdentitySecret,
    key: Box<PublicKey>,
    pub public: IdentityKey,
}

/// Persistable form of an identity (secrets).
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct IdentitySecret {
    seed: [u8; 32],
    #[zeroize(skip)]
    owner: [u8; 32],
}

impl Identity {
    pub fn generate() -> Self {
        Self::from_seed(random()).expect("fresh identity")
    }

    /// The identity of this seed, which belongs to nobody else.
    pub(crate) fn from_seed(seed: [u8; 32]) -> Result<Self> {
        let owner = [0; 32];
        Self::from_secret(&IdentitySecret { seed, owner })
    }

    pub fn to_secret(&self) -> IdentitySecret {
        self.secret.clone()
    }

    pub fn from_secret(s: &IdentitySecret) -> Result<Self> {
        let ed = Signer::from_seed(&ed_seed(&s.seed))?;
        let dsa_seed = Zeroizing::new(hmac256(&s.seed, b"hearth-identity-v2 ml-dsa-44"));
        let dsa = DsaSigner::from_seed(&dsa_seed)?;
        let key = Box::new(PublicKey {
            ed: ed.public(),
            dsa: dsa.public(),
            owner: s.owner,
        });
        Ok(Self {
            ed,
            dsa,
            secret: s.clone(),
            public: id_of(&key),
            key,
        })
    }

    /// The same keys as those of a device of `root`, under another ID.
    pub fn owned(&self, root: &IdentityKey) -> Self {
        let owner = owner_of(root, &self.keys());
        let seed = self.secret.seed;
        Self::from_secret(&IdentitySecret { seed, owner }).expect("the same keys")
    }

    /// Its public key, which its ID is made from.
    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    /// The hash of its keys alone, whomever they belong to.
    pub(crate) fn keys(&self) -> [u8; 32] {
        hash_keys(&self.key)
    }

    /// The secret number of its ID: `ID = n·G`.
    pub(crate) fn id_secret(&self) -> Zeroizing<Scalar> {
        let ed = curve::secret_of(&ed_seed(&self.secret.seed));
        Zeroizing::new(*ed + tweak(&self.key.ed, &self.keys(), &self.key.owner))
    }

    pub fn sign(&self, msg: &[u8]) -> Signature {
        let msg = signed_message(&self.public, msg);
        let mut sig = [0; clos_proto::SIGNATURE];
        let (ed, dsa) = sig.split_at_mut(ED_SIGNATURE);
        ed.copy_from_slice(&self.ed.sign(&msg));
        self.dsa.sign(&msg, dsa.try_into().unwrap());
        Signature(sig)
    }

    pub fn id_string(&self) -> String {
        identity_to_string(&self.public)
    }
}

/// What both algorithms sign. The ID in it binds the two keys together, and
/// to their owner.
fn signed_message(id: &IdentityKey, msg: &[u8]) -> Vec<u8> {
    [SIGN_CONTEXT, id, msg].concat()
}

/// The seed of the Ed25519 key of an identity.
fn ed_seed(seed: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(hmac256(seed, b"hearth-identity-v2 ed25519"))
}

/// Whose signature of `msg` this is: that of the identity whose public key
/// is `key`.
pub fn verify(key: &PublicKey, msg: &[u8], sig: &Signature) -> Result<IdentityKey> {
    let id = id_of(key);
    let msg = signed_message(&id, msg);
    let (ed, dsa) = sig.0.split_first_chunk::<ED_SIGNATURE>().unwrap();
    ed25519_verify(&key.ed, &msg, ed)?;
    dsa_verify(&key.dsa, &msg, dsa.try_into().unwrap())?;
    Ok(id)
}

/// [`verify`], when we know who should have signed.
pub fn verify_from(who: &IdentityKey, key: &PublicKey, msg: &[u8], sig: &Signature) -> Result<()> {
    match verify(key, msg, sig)? == *who {
        true => Ok(()),
        false => Err(CryptoError::BadSignature),
    }
}

/// The identity whose public key is `key`.
pub fn id_of(key: &PublicKey) -> IdentityKey {
    id_owned(&key.ed, &hash_keys(key), &key.owner)
}

fn hash_keys(key: &PublicKey) -> [u8; 32] {
    sha256(&[KEYS_CONTEXT, &key.ed, &key.dsa])
}

/// What is added to the Ed25519 key `ed` to make an ID of it: it depends on
/// all that the ID stands for.
fn tweak(ed: &[u8; 32], keys: &[u8; 32], owner: &[u8; 32]) -> Scalar {
    let all = sha256(&[ID_CONTEXT, keys, owner]);
    curve::scalar(&[POINT_CONTEXT, ed, &all])
}

/// The ID of the keys that hash to `keys`, of which `ed` is the Ed25519 one,
/// as those of `owner`.
fn id_owned(ed: &[u8; 32], keys: &[u8; 32], owner: &[u8; 32]) -> IdentityKey {
    // no key: nobody signs with these, whatever their ID
    curve::moved(ed, &tweak(ed, keys, owner))
        .unwrap_or_else(|| sha256(&[NO_POINT_CONTEXT, ed, keys, owner]))
}

/// What the keys of a device of `root` have as their owner. It depends on
/// them, so that nobody can tell the devices of one root by it.
fn owner_of(root: &IdentityKey, keys: &[u8; 32]) -> [u8; 32] {
    sha256(&[OWNER_CONTEXT, root, keys])
}

/// The ID of the device of `root` that has these `keys` ([`Identity::keys`]),
/// of which `ed` is the Ed25519 one.
pub(crate) fn device_id(root: &IdentityKey, ed: &[u8; 32], keys: &[u8; 32]) -> IdentityKey {
    id_owned(ed, keys, &owner_of(root, keys))
}

/// Human-shareable form of an identity (base58, 43-44 chars).
pub fn identity_to_string(pk: &IdentityKey) -> String {
    bs58::encode(pk).into_string()
}

/// The identity that [`identity_to_string`] wrote. Any 32 bytes may be one.
pub fn parse_identity(s: &str) -> Option<IdentityKey> {
    let v = bs58::decode(s.trim()).into_vec().ok()?;
    v.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn sign_verify_roundtrip() {
        let id = Identity::generate();
        let s = id.sign(b"msg");
        assert_eq!(verify(id.key(), b"msg", &s), Ok(id.public));
        assert!(verify(id.key(), b"msh", &s).is_err());
        assert_eq!(verify_from(&id.public, id.key(), b"msg", &s), Ok(()));
        let other = Identity::generate();
        let wrong = verify_from(&other.public, id.key(), b"msg", &s);
        assert_eq!(wrong, Err(CryptoError::BadSignature));
        let restored = Identity::from_secret(&id.to_secret()).unwrap();
        assert_eq!(restored.public, id.public);
        assert_eq!(restored.key(), id.key());
        assert_ne!(other.public, id.public);
        assert_eq!(parse_identity(&id.id_string()), Some(id.public));
        assert_eq!(parse_identity("not-a-key"), None);
        assert_eq!(parse_identity(&format!("1{}", id.id_string())), None);
    }

    /// Breaking one of the two algorithms is not enough.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn both_signatures_count() {
        let (id, other) = (Identity::generate(), Identity::generate());
        let (good, theirs) = (id.sign(b"msg"), id.sign(b"other"));
        for range in [0..ED_SIGNATURE, ED_SIGNATURE..clos_proto::SIGNATURE] {
            let mut half = good.clone();
            half.0[range.clone()].copy_from_slice(&theirs.0[range]);
            let checked = verify(id.key(), b"msg", &half);
            assert_eq!(checked, Err(CryptoError::BadSignature));
        }
        // nor is putting a key of ours beside one of theirs: it is someone else
        let mut mixed = id.key().clone();
        mixed.dsa = other.key().dsa;
        let neither = id_of(&mixed);
        assert!(neither != id.public && neither != other.public);
        assert!(verify(&mixed, b"msg", &good).is_err());
        let mut mixed = id.key().clone();
        mixed.ed = other.key().ed;
        let neither = id_of(&mixed);
        assert!(neither != id.public && neither != other.public);
        assert!(verify(&mixed, b"msg", &other.sign(b"msg")).is_err());
    }

    /// The owner of an identity has the secret number of its ID, and the ID
    /// is not the Ed25519 key itself.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn an_id_is_the_point_of_a_number_that_its_owner_has() {
        let id = Identity::generate();
        for id in [id.owned(&[1; 32]), id] {
            let key = curve::SigningKey::new(&id.id_secret(), Zeroizing::new(random()));
            assert_eq!(key.public(), id.public);
            assert_ne!(id.public, id.key().ed);
            assert_eq!(id_of(id.key()), id.public);
            // so what it signs with that number is checked with the ID alone
            let sig = key.sign(b"msg");
            assert_eq!(ed25519_verify(&id.public, b"msg", &sig), Ok(()));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_key_that_is_no_point_signs_nothing() {
        let id = Identity::generate();
        let mut key = id.key().clone();
        // y = 2 is on no point of the curve
        key.ed = [0; 32];
        key.ed[0] = 2;
        let nobody = id_of(&key);
        let sig = id.sign(b"msg");
        assert_eq!(verify(&key, b"msg", &sig), Err(CryptoError::BadSignature));
        let unknown = verify_from(&nobody, &key, b"msg", &sig);
        assert_eq!(unknown, Err(CryptoError::BadSignature));
        // its ID still tells it from the others
        assert_eq!(nobody, id_of(&key));
        let listed = device_id(&[1; 32], &key.ed, &hash_keys(&key));
        assert!(nobody != id.public && nobody != listed);
        key.owner = [1; 32];
        assert_ne!(id_of(&key), nobody);
    }

    /// The neutral point, with which anyone signs, and a point that RFC
    /// 8032 writes otherwise: keys of nobody, like bytes that are no point.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_point_that_is_no_key_signs_nothing() {
        let id = Identity::generate();
        let neutral: [u8; 32] = std::array::from_fn(|i| u8::from(i == 0));
        // p + 3, where 3 is the y of a point
        let mut above = [0xff; 32];
        (above[0], above[31]) = (0xf0, 0x7f);
        for ed in [neutral, above] {
            let mut key = id.key().clone();
            key.ed = ed;
            let nobody = id_of(&key);
            let plain = sha256(&[NO_POINT_CONTEXT, &ed, &hash_keys(&key), &key.owner]);
            assert_eq!(nobody, plain, "a hash, not a point made from the key");
            // what the neutral point signs for any message: R = r·G, S = r
            let r = curve::scalar(&[b"r"]);
            let mut sig = id.sign(b"msg");
            let commitment = curve::SigningKey::new(&r, Zeroizing::new([0; 32])).public();
            sig.0[..32].copy_from_slice(&commitment);
            sig.0[32..64].copy_from_slice(&r.to_bytes());
            let msg = signed_message(&nobody, b"msg");
            assert!(ed25519_verify(&ed, &msg, sig.0.first_chunk().unwrap()).is_err());
            assert_eq!(verify(&key, b"msg", &sig), Err(CryptoError::BadSignature));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_same_keys_have_another_id_under_each_owner() {
        let id = Identity::generate();
        let (a, b) = (id.owned(&[1; 32]), id.owned(&[2; 32]));
        assert_eq!((id.keys(), id.keys()), (a.keys(), b.keys()));
        assert!(a.public != b.public && a.public != id.public);
        assert_eq!(a.public, id.owned(&[1; 32]).public);
        assert_eq!(a.public, b.owned(&[1; 32]).public, "whoever had them");
        let listed = device_id(&[1; 32], &id.key().ed, &id.keys());
        assert_eq!(listed, a.public);
        assert_eq!(id_of(a.key()), a.public);
        assert_eq!(id.key().owner, [0; 32]);
        // the owner is not to be read in the key, nor the same on two devices
        let other = Identity::generate().owned(&[1; 32]);
        assert!(a.key().owner != [1; 32] && a.key().owner != other.key().owner);
        let kept = Identity::from_secret(&a.to_secret()).unwrap();
        assert_eq!(kept.public, a.public);
        // what one says is not taken as from the other
        assert!(verify(b.key(), b"msg", &a.sign(b"msg")).is_err());
    }
}
