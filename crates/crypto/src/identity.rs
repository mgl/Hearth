//! Who someone is: a key pair that signs, made on their device; no account,
//! no phone number, no e-mail.
//!
//! * A signature is two, of the same message: Ed25519 and ML-DSA-44 (FIPS
//!   204). Forging one takes breaking both, so neither a quantum computer nor
//!   a flaw found in the younger ML-DSA is enough.
//! * The ID that people share is the hash of the public key, which is too
//!   long to be typed: whoever shows a signature shows the key with it, and
//!   [`verify`] says whose it is.
//! * The keys of a device also say whom they belong to ([`Identity::owned`]),
//!   so its ID does too: see [`crate::devices`].

use crate::backend::{DsaSigner, Signer, dsa_verify, ed25519_verify};
use crate::prims::{hmac256, random, sha256};
use crate::{CryptoError, Result};
use hearth_proto::{PublicKey, Signature};
use serde::{Deserialize, Serialize};

pub use hearth_proto::IdentityKey;

const SIGN_CONTEXT: &[u8] = b"hearth-signature-v2";
const KEYS_CONTEXT: &[u8] = b"hearth-keys-v2";
const ID_CONTEXT: &[u8] = b"hearth-id-v2";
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
        let ed = Signer::from_seed(&hmac256(&s.seed, b"hearth-identity-v2 ed25519"))?;
        let dsa = DsaSigner::from_seed(&hmac256(&s.seed, b"hearth-identity-v2 ml-dsa-44"))?;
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

    /// Its public key, which its ID is the hash of.
    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    /// The hash of its keys alone, whomever they belong to.
    pub(crate) fn keys(&self) -> [u8; 32] {
        hash_keys(&self.key)
    }

    pub fn sign(&self, msg: &[u8]) -> Signature {
        let msg = signed_message(&self.public, msg);
        let mut sig = [0; hearth_proto::SIGNATURE];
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

/// Check a plain Ed25519 signature, for what other tools sign: a quantum
/// computer could make one.
pub fn verify_ed25519(key: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> Result<()> {
    ed25519_verify(key, msg, sig)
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
    id_owned(&hash_keys(key), &key.owner)
}

fn hash_keys(key: &PublicKey) -> [u8; 32] {
    sha256(&[KEYS_CONTEXT, &key.ed, &key.dsa])
}

fn id_owned(keys: &[u8; 32], owner: &[u8; 32]) -> IdentityKey {
    sha256(&[ID_CONTEXT, keys, owner])
}

/// What the keys of a device of `root` have as their owner. It depends on
/// them, so that nobody can tell the devices of one root by it.
fn owner_of(root: &IdentityKey, keys: &[u8; 32]) -> [u8; 32] {
    sha256(&[OWNER_CONTEXT, root, keys])
}

/// The ID of the device of `root` that has these `keys` ([`Identity::keys`]).
pub(crate) fn device_id(root: &IdentityKey, keys: &[u8; 32]) -> IdentityKey {
    id_owned(keys, &owner_of(root, keys))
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
        for range in [0..ED_SIGNATURE, ED_SIGNATURE..hearth_proto::SIGNATURE] {
            let mut half = good.clone();
            half.0[range.clone()].copy_from_slice(&theirs.0[range]);
            let checked = verify(id.key(), b"msg", &half);
            assert_eq!(checked, Err(CryptoError::BadSignature));
        }
        // nor is putting a key of ours beside one of theirs: it is someone else
        let mut mixed = id.key().clone();
        mixed.dsa = other.key().dsa;
        assert_ne!(id_of(&mixed), id.public);
        assert_ne!(id_of(&mixed), other.public);
        assert!(verify(&mixed, b"msg", &good).is_err());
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
        assert_eq!(a.public, device_id(&[1; 32], &id.keys()));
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
