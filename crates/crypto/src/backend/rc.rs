use super::DSA_SIGNATURE;
use crate::{CryptoError, Result, curve};
use aes_gcm::aead::AeadInOut;
use aes_gcm::{Aes256Gcm, KeyInit};
use clos_proto::DSA_PUBLIC;
use hmac::{Hmac, Mac};
use ml_dsa::MlDsa44;
use sha2::{Digest, Sha256, Sha512};
use zeroize::Zeroize;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [core::mem::MaybeUninit::uninit(); N];
    let filled = getrandom::fill_uninit(&mut b).expect("system RNG failure");
    (&*filled).try_into().unwrap()
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    MacKey::new(key).sign(data)
}

/// HMAC-SHA256.
pub struct MacKey(Hmac<Sha256>);

impl MacKey {
    pub fn new(key: &[u8]) -> Self {
        Self(<Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("any key length"))
    }
    pub fn sign(&self, data: &[u8]) -> [u8; 32] {
        let mut m = self.0.clone();
        m.update(data);
        m.finalize().into_bytes().into()
    }
}

pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) {
    hkdf::Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, out)
        .expect("HKDF output length within bounds");
}

/// AES-256-GCM.
pub struct AeadKey(Aes256Gcm);

impl AeadKey {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(Aes256Gcm::new(key.into()))
    }

    pub fn seal(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) {
        self.0
            .encrypt_in_place(&nonce.into(), aad, buf)
            .expect("AES-GCM seal");
    }

    pub fn open(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) -> Result<()> {
        self.0
            .decrypt_in_place(&nonce.into(), aad, buf)
            .map_err(|_| CryptoError::Decrypt)
    }
}

pub fn x25519_public(secret: &[u8; 32]) -> Result<[u8; 32]> {
    let sk = x25519_dalek::StaticSecret::from(*secret);
    Ok(x25519_dalek::PublicKey::from(&sk).to_bytes())
}

/// X25519. Rejects low-order / non-contributory peer keys (all-zero output).
pub fn x25519(secret: &[u8; 32], peer: &[u8; 32]) -> Result<[u8; 32]> {
    let sk = x25519_dalek::StaticSecret::from(*secret);
    let shared = sk.diffie_hellman(&x25519_dalek::PublicKey::from(*peer));
    if !shared.was_contributory() {
        return Err(CryptoError::BadKey);
    }
    Ok(shared.to_bytes())
}

/// Ed25519 signing key.
pub struct Signer(ed25519_dalek::SigningKey);

impl Signer {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        Ok(Self(ed25519_dalek::SigningKey::from_bytes(seed)))
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        use ed25519_dalek::Signer as _;
        self.0.sign(msg).to_bytes()
    }
}

/// Refuses what [`super::aws`] refuses: a key that RFC 8032 does not write
/// so, besides what `verify_strict` refuses (a key or a point of a signature
/// of small order, a point of a signature written in a second way).
pub fn ed25519_verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> Result<()> {
    curve::point(pk).ok_or(CryptoError::BadSignature)?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(pk).map_err(|_| CryptoError::BadSignature)?;
    vk.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(sig))
        .map_err(|_| CryptoError::BadSignature)
}

/// ML-DSA-44 signing key.
pub struct DsaSigner(Box<ml_dsa::SigningKey<MlDsa44>>);

impl DsaSigner {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        Ok(Self(Box::new(ml_dsa::SigningKey::from_seed(
            &(*seed).into(),
        ))))
    }

    pub fn public(&self) -> [u8; DSA_PUBLIC] {
        self.0.expanded_key().verifying_key().encode().into()
    }

    pub fn sign(&self, msg: &[u8], out: &mut [u8; DSA_SIGNATURE]) {
        // hedged, as FIPS 204 recommends and aws-lc does
        let mut hedge = random::<32>();
        let sig = self
            .0
            .expanded_key()
            .sign_internal(&[&[0, 0], msg], &hedge.into());
        hedge.zeroize();
        *out = sig.encode().into();
    }
}

pub fn dsa_verify(pk: &[u8; DSA_PUBLIC], msg: &[u8], sig: &[u8; DSA_SIGNATURE]) -> Result<()> {
    let vk = ml_dsa::VerifyingKey::<MlDsa44>::decode(&(*pk).into());
    let sig = ml_dsa::Signature::decode(&(*sig).into()).ok_or(CryptoError::BadSignature)?;
    vk.verify_with_context(msg, &[], &sig)
        .then_some(())
        .ok_or(CryptoError::BadSignature)
}
