//! Thin, misuse-resistant wrappers over the primitive backend.

use crate::backend;
use crate::{CryptoError, Result};
use hearth_proto::{KEM_CIPHERTEXT, KEM_PUBLIC};
use zeroize::Zeroize;

pub const KEY_LEN: usize = 32;

pub fn random<const N: usize>() -> [u8; N] {
    backend::random()
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    backend::sha256(parts)
}

pub fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    backend::hmac256(key, data)
}

/// A key for many [`hmac256`]: half of the work is done once.
pub struct MacKey(backend::MacKey);

impl MacKey {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(backend::MacKey::new(key))
    }

    pub fn sign(&self, data: &[u8]) -> [u8; 32] {
        self.0.sign(data)
    }
}

/// HKDF-SHA256 extract-and-expand into `out`.
pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) {
    backend::hkdf(salt, ikm, info, out)
}

/// An AES-256-GCM key (hardware accelerated).
pub struct Aead(backend::AeadKey);

impl Aead {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(backend::AeadKey::new(key))
    }

    /// Encrypts `buf` in place and appends the 16-byte tag.
    pub fn seal(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) {
        self.0.seal(nonce, aad, buf)
    }

    /// Decrypts `buf` in place; on success truncates it to the plaintext.
    pub fn open(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) -> Result<()> {
        self.0.open(nonce, aad, buf)
    }

    /// Decrypt a borrowed ciphertext into a fresh buffer.
    pub fn open_to_vec(&self, nonce: [u8; 12], aad: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
        let mut buf = ct.to_vec();
        self.open(nonce, aad, &mut buf)?;
        Ok(buf)
    }
}

/// Single-use message key -> (AES key, nonce) and seal/open.
pub fn seal_with_message_key(mk: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let (mut key, nonce) = expand_message_key(mk);
    let mut buf = Vec::with_capacity(plaintext.len() + 16);
    buf.extend_from_slice(plaintext);
    Aead::new(&key).seal(nonce, aad, &mut buf);
    key.zeroize();
    buf
}

pub fn open_with_message_key(mk: &[u8; 32], aad: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
    let (mut key, nonce) = expand_message_key(mk);
    let r = Aead::new(&key).open_to_vec(nonce, aad, ct);
    key.zeroize();
    r
}

fn expand_message_key(mk: &[u8; 32]) -> ([u8; 32], [u8; 12]) {
    let mut okm = [0u8; 44];
    hkdf(&[0u8; 32], mk, b"hearth-message-keys", &mut okm);
    let key: [u8; 32] = okm[..32].try_into().unwrap();
    let nonce: [u8; 12] = okm[32..].try_into().unwrap();
    okm.zeroize();
    (key, nonce)
}

/// X25519 key pair whose secret can be persisted.
#[derive(Clone, serde::Serialize, serde::Deserialize, zeroize::ZeroizeOnDrop)]
pub struct XKeyPair {
    secret: [u8; 32],
    #[zeroize(skip)]
    pub public: [u8; 32],
}

impl std::fmt::Debug for XKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "XKeyPair({:02x?}..)", &self.public[..4])
    }
}

impl XKeyPair {
    pub fn generate() -> Self {
        Self::from_secret(random::<32>()).expect("X25519 keygen")
    }

    pub fn from_secret(secret: [u8; 32]) -> Result<Self> {
        let public = backend::x25519_public(&secret)?;
        Ok(Self { secret, public })
    }

    /// X25519. Rejects low-order / non-contributory peer keys (all-zero output).
    pub fn dh(&self, peer: &[u8; 32]) -> Result<[u8; 32]> {
        backend::x25519(&self.secret, peer)
    }
}

/// ML-KEM-768 (FIPS 203) decapsulation key, kept as its 64-byte seed.
///
/// One implementation on every target (RustCrypto `ml-kem`): aws-lc-rs cannot
/// derive a key from its seed, and the browser has no other. A KEM runs once
/// per session, so its speed does not matter; the tests check it against
/// aws-lc-rs.
#[derive(Clone, serde::Serialize, serde::Deserialize, zeroize::ZeroizeOnDrop)]
pub struct KemSecret(#[serde(with = "serde_big_array::BigArray")] [u8; 64]);

impl std::fmt::Debug for KemSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KemSecret(..)")
    }
}

impl KemSecret {
    pub fn generate() -> Self {
        Self(random())
    }

    fn key(&self) -> ml_kem::ml_kem_768::DecapsulationKey {
        ml_kem::ml_kem_768::DecapsulationKey::from_seed(self.0.into())
    }

    pub fn public(&self) -> [u8; KEM_PUBLIC] {
        use ml_kem::KeyExport;
        self.key().encapsulation_key().to_bytes().into()
    }

    /// The shared secret of `ct`. A ciphertext that was not made for this
    /// key gives an unrelated secret (implicit rejection), never an error.
    pub fn decapsulate(&self, ct: &[u8; KEM_CIPHERTEXT]) -> [u8; 32] {
        use ml_kem::Decapsulate;
        self.key().decapsulate(&(*ct).into()).into()
    }
}

/// A fresh shared secret for the holder of `public`, and its ciphertext.
pub fn encapsulate(public: &[u8; KEM_PUBLIC]) -> Result<([u8; KEM_CIPHERTEXT], [u8; 32])> {
    let ek = ml_kem::ml_kem_768::EncapsulationKey::new(&(*public).into())
        .map_err(|_| CryptoError::BadKey)?;
    let mut m = random::<32>();
    let (ct, ss) = ek.encapsulate_deterministic(&m.into());
    m.zeroize();
    Ok((ct.into(), ss.into()))
}

/// ISO/IEC 7816-4 padding to a multiple of `block` bytes (hides exact lengths).
pub fn pad(data: &[u8], block: usize) -> Vec<u8> {
    let padded = (data.len() + 1).div_ceil(block) * block;
    let mut v = Vec::with_capacity(padded);
    v.extend_from_slice(data);
    v.push(0x80);
    v.resize(padded, 0);
    v
}

pub fn unpad(mut data: Vec<u8>) -> Result<Vec<u8>> {
    let pos = data
        .iter()
        .rposition(|&b| b != 0)
        .ok_or(CryptoError::Malformed)?;
    if data[pos] != 0x80 {
        return Err(CryptoError::Malformed);
    }
    data.truncate(pos);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_key_makes_the_same_hmac_each_time() {
        let key = MacKey::new(&[7; 32]);
        for data in [&b"one"[..], b"two"] {
            assert_eq!(key.sign(data), hmac256(&[7; 32], data));
        }
    }

    #[test]
    fn x25519_agrees() {
        let a = XKeyPair::generate();
        let b = XKeyPair::generate();
        assert_eq!(a.dh(&b.public).unwrap(), b.dh(&a.public).unwrap());
        let a2 = XKeyPair::from_secret(a.secret).unwrap();
        assert_eq!(a2.public, a.public);
    }

    #[test]
    fn rejects_low_order() {
        let a = XKeyPair::generate();
        assert!(a.dh(&[0u8; 32]).is_err());
    }

    #[test]
    fn kem_agrees() {
        let k = KemSecret::generate();
        let (ct, ss) = encapsulate(&k.public()).unwrap();
        assert_eq!(k.decapsulate(&ct), ss);
        assert_ne!(ss, [0; 32]);
        let mut bad = ct;
        bad[0] ^= 1;
        assert_ne!(k.decapsulate(&bad), ss, "implicit rejection");
        assert_ne!(KemSecret::generate().decapsulate(&ct), ss);
        // encapsulation keys are checked: coefficients must be below q
        assert_eq!(encapsulate(&[0xff; KEM_PUBLIC]), Err(CryptoError::BadKey));
    }

    /// The RustCrypto implementation against aws-lc-rs's, both ways.
    #[cfg(not(any(target_arch = "wasm32", miri)))]
    #[test]
    fn kem_matches_aws_lc() {
        use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
        let k = KemSecret::generate();
        let ek = EncapsulationKey::new(&ML_KEM_768, &k.public()).unwrap();
        let (ct, ss) = ek.encapsulate().unwrap();
        let ct: [u8; KEM_CIPHERTEXT] = ct.as_ref().try_into().unwrap();
        assert_eq!(k.decapsulate(&ct).as_slice(), ss.as_ref());

        let dk = DecapsulationKey::generate(&ML_KEM_768).unwrap();
        let public = dk.encapsulation_key().unwrap().key_bytes().unwrap();
        let (ct, ss) = encapsulate(public.as_ref().try_into().unwrap()).unwrap();
        let theirs = dk.decapsulate(Ciphertext::from(ct.as_slice())).unwrap();
        assert_eq!(theirs.as_ref(), ss.as_slice());
    }

    #[test]
    fn padding() {
        for n in 0..200 {
            let d = vec![7u8; n];
            let p = pad(&d, 64);
            assert_eq!(p.len() % 64, 0);
            assert_eq!(unpad(p).unwrap(), d);
        }
    }

    #[test]
    fn aead_tamper() {
        let mk = random::<32>();
        let mut ct = seal_with_message_key(&mk, b"ad", b"hello");
        assert_eq!(open_with_message_key(&mk, b"ad", &ct).unwrap(), b"hello");
        assert!(open_with_message_key(&mk, b"ae", &ct).is_err());
        ct[0] ^= 1;
        assert!(open_with_message_key(&mk, b"ad", &ct).is_err());
    }
}
