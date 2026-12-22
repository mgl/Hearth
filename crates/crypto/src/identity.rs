//! Long-term identity: an Ed25519 signing key plus an X25519 key signed by it.
//! Generated locally; no account, no phone number, no e-mail.

use crate::Result;
use crate::backend::{self, Signer};
use crate::prims::XKeyPair;
use serde::{Deserialize, Serialize};

pub type IdentityKey = [u8; 32];

const X_SIG_CONTEXT: &[u8] = b"hearth-identity-x25519-v1";

pub struct Identity {
    signing: Signer,
    seed: zeroize::Zeroizing<[u8; 32]>,
    pub public: IdentityKey,
    pub x: XKeyPair,
    pub x_sig: [u8; 64],
}

/// Persistable form of an identity (secrets).
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct IdentitySecret {
    seed: [u8; 32],
    x: XKeyPair,
}

impl Identity {
    pub fn generate() -> Self {
        let seed = crate::prims::random::<32>();
        Self::from_parts(seed, XKeyPair::generate()).expect("fresh identity")
    }

    pub(crate) fn from_parts(seed: [u8; 32], x: XKeyPair) -> Result<Self> {
        let signing = Signer::from_seed(&seed)?;
        let public: IdentityKey = signing.public();
        let x_sig = sig64(&signing, &[X_SIG_CONTEXT, &x.public].concat());
        Ok(Self {
            signing,
            seed: zeroize::Zeroizing::new(seed),
            public,
            x,
            x_sig,
        })
    }

    pub fn to_secret(&self) -> IdentitySecret {
        IdentitySecret {
            seed: *self.seed,
            x: self.x.clone(),
        }
    }

    pub fn from_secret(s: &IdentitySecret) -> Result<Self> {
        Self::from_parts(s.seed, s.x.clone())
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        sig64(&self.signing, msg)
    }

    pub fn id_string(&self) -> String {
        identity_to_string(&self.public)
    }
}

fn sig64(kp: &Signer, msg: &[u8]) -> [u8; 64] {
    kp.sign(msg)
}

pub fn verify(pk: &IdentityKey, msg: &[u8], sig: &[u8; 64]) -> Result<()> {
    backend::ed25519_verify(pk, msg, sig)
}

/// Verify that `x` is the X25519 identity key certified by `identity`.
pub fn verify_identity_x(identity: &IdentityKey, x: &[u8; 32], sig: &[u8; 64]) -> Result<()> {
    verify(identity, &[X_SIG_CONTEXT, x].concat(), sig)
}

/// Generate a fresh Ed25519 key pair (used for per-group sender signing keys).
pub fn ed25519_generate() -> ([u8; 32], IdentityKey) {
    let seed = crate::prims::random::<32>();
    let kp = Signer::from_seed(&seed).expect("seed");
    (seed, kp.public())
}

pub fn ed25519_public(seed: &[u8; 32]) -> IdentityKey {
    Signer::from_seed(seed).expect("seed").public()
}

pub fn ed25519_sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let kp = Signer::from_seed(seed).expect("seed");
    sig64(&kp, msg)
}

/// Human-shareable form of an identity (base58, 43-44 chars).
pub fn identity_to_string(pk: &IdentityKey) -> String {
    bs58::encode(pk).into_string()
}

pub fn parse_identity(s: &str) -> Option<IdentityKey> {
    let v = bs58::decode(s.trim()).into_vec().ok()?;
    let pk: IdentityKey = v.try_into().ok()?;
    // Reject anything that is not a valid Ed25519 point encoding: verifying a
    // dummy signature fails either way, so validate by attempting a parse.
    backend::ed25519_valid_public(&pk).then_some(())?;
    Some(pk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_roundtrip() {
        let id = Identity::generate();
        let s = id.sign(b"msg");
        verify(&id.public, b"msg", &s).unwrap();
        assert!(verify(&id.public, b"msh", &s).is_err());
        verify_identity_x(&id.public, &id.x.public, &id.x_sig).unwrap();
        let restored = Identity::from_secret(&id.to_secret()).unwrap();
        assert_eq!(restored.public, id.public);
        assert_eq!(restored.x.public, id.x.public);
        assert_eq!(parse_identity(&id.id_string()), Some(id.public));
        assert_eq!(parse_identity("not-a-key"), None);
    }

    #[test]
    fn identity_x_certificate_is_checked() {
        let id = Identity::generate();
        let other = Identity::generate();
        assert!(verify_identity_x(&id.public, &other.x.public, &id.x_sig).is_err());
        assert!(verify_identity_x(&other.public, &id.x.public, &id.x_sig).is_err());
        let mut sig = id.x_sig;
        sig[10] ^= 1;
        assert!(verify_identity_x(&id.public, &id.x.public, &sig).is_err());
    }

    #[test]
    fn ids_that_are_not_curve_points_are_refused() {
        // 32 bytes of 2 do not encode a point (both backends agree)
        assert_eq!(parse_identity(&bs58::encode([2u8; 32]).into_string()), None);
        assert!(parse_identity(&bs58::encode([1u8; 32]).into_string()).is_some());
    }
}
