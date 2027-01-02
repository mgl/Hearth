use super::DSA_SIGNATURE;
use crate::{CryptoError, Result, curve};
use aws_lc_rs::encoding::AsBigEndian;
use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, PqdsaKeyPair};
use aws_lc_rs::{aead, agreement, digest, hkdf, hmac, rand};
use clos_proto::DSA_PUBLIC;

pub fn random<const N: usize>() -> [u8; N] {
    rand::generate(&rand::SystemRandom::new())
        .expect("system RNG failure")
        .expose()
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    for p in parts {
        ctx.update(p);
    }
    ctx.finish().as_ref().try_into().unwrap()
}

pub fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut ctx = digest::Context::new(&digest::SHA512);
    for p in parts {
        ctx.update(p);
    }
    ctx.finish().as_ref().try_into().unwrap()
}

pub fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    MacKey::new(key).sign(data)
}

/// HMAC-SHA256.
pub struct MacKey(hmac::Key);

impl MacKey {
    pub fn new(key: &[u8]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, key))
    }
    pub fn sign(&self, data: &[u8]) -> [u8; 32] {
        hmac::sign(&self.0, data).as_ref().try_into().unwrap()
    }
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let info = [info];
    prk.expand(&info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .expect("HKDF output length within bounds");
}

/// AES-256-GCM.
pub struct AeadKey(aead::LessSafeKey);

impl AeadKey {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, key).expect("32-byte key"),
        ))
    }

    pub fn seal(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) {
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad),
                buf,
            )
            .expect("AES-GCM seal");
    }

    pub fn open(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) -> Result<()> {
        let len = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad),
                buf,
            )
            .map_err(|_| CryptoError::Decrypt)?
            .len();
        buf.truncate(len);
        Ok(())
    }
}

fn x_private(secret: &[u8; 32]) -> Result<agreement::PrivateKey> {
    agreement::PrivateKey::from_private_key(&agreement::X25519, secret)
        .map_err(|_| CryptoError::BadKey)
}

pub fn x25519_public(secret: &[u8; 32]) -> Result<[u8; 32]> {
    let sk = x_private(secret)?;
    debug_assert_eq!(
        AsBigEndian::<aws_lc_rs::encoding::Curve25519SeedBin>::as_be_bytes(&sk)
            .map(|b| b.as_ref().to_vec())
            .ok(),
        Some(secret.to_vec())
    );
    sk.compute_public_key()
        .map_err(|_| CryptoError::BadKey)?
        .as_ref()
        .try_into()
        .map_err(|_| CryptoError::BadKey)
}

/// X25519. Rejects low-order / non-contributory peer keys (all-zero output).
pub fn x25519(secret: &[u8; 32], peer: &[u8; 32]) -> Result<[u8; 32]> {
    let sk = x_private(secret)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, peer);
    let out: [u8; 32] = agreement::agree(&sk, peer, CryptoError::BadKey, |k| {
        k.try_into().map_err(|_| CryptoError::BadKey)
    })?;
    if out.iter().all(|&b| b == 0) {
        return Err(CryptoError::BadKey);
    }
    Ok(out)
}

/// Ed25519 signing key.
pub struct Signer(Ed25519KeyPair);

impl Signer {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        Ed25519KeyPair::from_seed_unchecked(seed)
            .map(Self)
            .map_err(|_| CryptoError::BadKey)
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.public_key().as_ref().try_into().unwrap()
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.0
            .sign(msg)
            .as_ref()
            .try_into()
            .expect("64-byte signature")
    }
}

/// Refuses what [`super::rc`] refuses: aws-lc takes neither a key nor the
/// point of a signature written in a second way, and the points of small
/// order are refused here.
pub fn ed25519_verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> Result<()> {
    if curve::small(pk) || curve::small(sig.first_chunk().unwrap()) {
        return Err(CryptoError::BadSignature);
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, pk)
        .verify(msg, sig)
        .map_err(|_| CryptoError::BadSignature)
}

/// ML-DSA-44 signing key.
pub struct DsaSigner(PqdsaKeyPair);

impl DsaSigner {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        PqdsaKeyPair::from_seed(&signature::ML_DSA_44_SIGNING, seed)
            .map(Self)
            .map_err(|_| CryptoError::BadKey)
    }

    pub fn public(&self) -> [u8; DSA_PUBLIC] {
        self.0.public_key().as_ref().try_into().unwrap()
    }

    pub fn sign(&self, msg: &[u8], out: &mut [u8; DSA_SIGNATURE]) {
        let len = self.0.sign(msg, out).expect("ML-DSA signature");
        debug_assert_eq!(len, DSA_SIGNATURE);
    }
}

pub fn dsa_verify(pk: &[u8; DSA_PUBLIC], msg: &[u8], sig: &[u8; DSA_SIGNATURE]) -> Result<()> {
    signature::UnparsedPublicKey::new(&signature::ML_DSA_44, pk)
        .verify(msg, sig)
        .map_err(|_| CryptoError::BadSignature)
}
