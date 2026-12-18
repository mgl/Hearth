//! Long-term identity: an Ed25519 signing key plus an X25519 key signed by it.
//! Generated locally; no account, no phone number, no e-mail.

use crate::prims::XKeyPair;
use crate::{CryptoError, Result};
use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};

pub type IdentityKey = [u8; 32];

const X_SIG_CONTEXT: &[u8] = b"hearth-identity-x25519-v1";

pub struct Identity {
    signing: Ed25519KeyPair,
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

    fn from_parts(seed: [u8; 32], x: XKeyPair) -> Result<Self> {
        let signing =
            Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| CryptoError::BadKey)?;
        let public: IdentityKey = signing
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| CryptoError::BadKey)?;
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

fn sig64(kp: &Ed25519KeyPair, msg: &[u8]) -> [u8; 64] {
    kp.sign(msg).as_ref().try_into().expect("64-byte signature")
}

pub fn verify(pk: &IdentityKey, msg: &[u8], sig: &[u8; 64]) -> Result<()> {
    signature::UnparsedPublicKey::new(&signature::ED25519, pk)
        .verify(msg, sig)
        .map_err(|_| CryptoError::BadSignature)
}

/// Verify that `x` is the X25519 identity key certified by `identity`.
pub fn verify_identity_x(identity: &IdentityKey, x: &[u8; 32], sig: &[u8; 64]) -> Result<()> {
    verify(identity, &[X_SIG_CONTEXT, x].concat(), sig)
}

/// Generate a fresh Ed25519 key pair (used for per-group sender signing keys).
pub fn ed25519_generate() -> ([u8; 32], IdentityKey) {
    let seed = crate::prims::random::<32>();
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed).expect("seed");
    (seed, kp.public_key().as_ref().try_into().unwrap())
}

pub fn ed25519_sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let kp = Ed25519KeyPair::from_seed_unchecked(seed).expect("seed");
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
    signature::ParsedPublicKey::new(&signature::ED25519, pk).ok()?;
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
}
