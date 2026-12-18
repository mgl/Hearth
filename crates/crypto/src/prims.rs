//! Thin, misuse-resistant wrappers over aws-lc-rs.

use crate::{CryptoError, Result};
use aws_lc_rs::encoding::AsBigEndian;
use aws_lc_rs::{aead, agreement, digest, hkdf, hmac, rand};
use zeroize::Zeroize;

pub const KEY_LEN: usize = 32;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::fill(&mut b).expect("system RNG failure");
    b
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    for p in parts {
        ctx.update(p);
    }
    ctx.finish().as_ref().try_into().unwrap()
}

pub fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().try_into().unwrap()
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// HKDF-SHA256 extract-and-expand into `out`.
pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let info = [info];
    prk.expand(&info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .expect("HKDF output length within bounds");
}

/// An AES-256-GCM key (hardware accelerated).
pub struct Aead(aead::LessSafeKey);

impl Aead {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, key).expect("32-byte key"),
        ))
    }

    /// Encrypts `buf` in place and appends the 16-byte tag.
    pub fn seal(&self, nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) {
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad),
                buf,
            )
            .expect("AES-GCM seal");
    }

    /// Decrypts `buf` in place; on success truncates it to the plaintext.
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
        let sk = agreement::PrivateKey::generate(&agreement::X25519).expect("X25519 keygen");
        Self::from_private(&sk)
    }

    fn from_private(sk: &agreement::PrivateKey) -> Self {
        let secret: [u8; 32] =
            AsBigEndian::<aws_lc_rs::encoding::Curve25519SeedBin>::as_be_bytes(sk)
                .expect("X25519 export")
                .as_ref()
                .try_into()
                .expect("32 bytes");
        let public: [u8; 32] = sk
            .compute_public_key()
            .expect("pubkey")
            .as_ref()
            .try_into()
            .unwrap();
        Self { secret, public }
    }

    pub fn from_secret(secret: [u8; 32]) -> Result<Self> {
        let sk = agreement::PrivateKey::from_private_key(&agreement::X25519, &secret)
            .map_err(|_| CryptoError::BadKey)?;
        Ok(Self::from_private(&sk))
    }

    /// X25519. Rejects low-order / non-contributory peer keys (all-zero output).
    pub fn dh(&self, peer: &[u8; 32]) -> Result<[u8; 32]> {
        let sk = agreement::PrivateKey::from_private_key(&agreement::X25519, &self.secret)
            .map_err(|_| CryptoError::BadKey)?;
        let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, peer);
        let out: [u8; 32] = agreement::agree(&sk, peer, CryptoError::BadKey, |k| {
            k.try_into().map_err(|_| CryptoError::BadKey)
        })?;
        if out.iter().all(|&b| b == 0) {
            return Err(CryptoError::BadKey);
        }
        Ok(out)
    }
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
