//! Signatures of releases: what the desktop app checks before it updates
//! itself. The project signs with an [`Identity`] kept for that, so both
//! Ed25519 and ML-DSA must be broken to forge one, and the app needs only its
//! ID.

use crate::identity::{Identity, IdentityKey, identity_to_string, verify_from};
use crate::prims::random;
use crate::{CryptoError, Result};
use hearth_proto::{PublicKey, Signature};

const RELEASE_CONTEXT: &[u8] = b"hearth-release-v1";
/// Most that a signature takes, its public key included.
pub const MAX_SIGNATURE: usize = 4096;

/// A new key: the private one, to keep secret, and the public one.
pub fn generate() -> (String, String) {
    let seed = random();
    let id = Identity::from_seed(seed).expect("fresh identity");
    (bs58::encode(seed).into_string(), id.id_string())
}

/// Sign `list` with this private key, and check it with the public one that
/// the app has.
pub fn sign(private: &str, public: &str, list: &[u8]) -> Result<Vec<u8>> {
    let seed = bs58::decode(private.trim()).into_vec().ok();
    let seed = seed.and_then(|s| s.try_into().ok());
    let id = Identity::from_seed(seed.ok_or(CryptoError::Malformed)?)?;
    if identity_to_string(&id.public) != public.trim() {
        return Err(CryptoError::BadSignature);
    }
    let signed = (id.key(), id.sign(&message(list)));
    postcard::to_allocvec(&signed).map_err(|_| CryptoError::Internal)
}

/// Whether `signature` is one of `list` by the owner of `public`.
pub fn verify(public: &IdentityKey, list: &[u8], signature: &[u8]) -> Result<()> {
    let (key, sig): (PublicKey, Signature) =
        postcard::from_bytes(signature).map_err(|_| CryptoError::Malformed)?;
    verify_from(public, &key, &message(list), &sig)
}

fn message(list: &[u8]) -> Vec<u8> {
    [RELEASE_CONTEXT, list].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::parse_identity;

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_release_is_taken_only_as_its_key_signed_it() {
        let (private, public) = generate();
        let id = parse_identity(&public).unwrap();
        let signature = sign(&private, &format!("{public}\n"), b"list").unwrap();
        assert!(signature.len() <= MAX_SIGNATURE);
        assert_eq!(verify(&id, b"list", &signature), Ok(()));
        let refused = Err(CryptoError::BadSignature);
        assert_eq!(verify(&id, b"lisp", &signature), refused);
        let cut = &signature[..signature.len() - 1];
        assert_eq!(verify(&id, b"list", cut), Err(CryptoError::Malformed));

        let (theirs, their_public) = generate();
        let forged = sign(&theirs, &their_public, b"list").unwrap();
        assert_eq!(verify(&id, b"list", &forged), refused);
        assert!(sign(&theirs, &public, b"list").is_err(), "not this key");
        assert!(sign("", &public, b"list").is_err());
    }

    /// What the key says elsewhere is not a release.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_release_is_signed_as_one() {
        let id = Identity::generate();
        let other = (id.key(), id.sign(b"list"));
        let other = postcard::to_allocvec(&other).unwrap();
        let refused = Err(CryptoError::BadSignature);
        assert_eq!(verify(&id.public, b"list", &other), refused);
    }
}
