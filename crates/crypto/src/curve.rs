//! The curve of Ed25519, for what its signatures alone do not give: a public
//! key moved or multiplied by a number that everyone can compute, and the
//! secret key that goes with it.
//!
//! * An Ed25519 public key is the point `a·G`, where `a` is the secret
//!   number that RFC 8032 makes of the seed. So `a·G + t·G` is the public key
//!   of `a + t`, and `h·(a·G)` that of `h·a`: whoever has `a` signs for them,
//!   and nobody else does.
//! * [`SigningKey`] signs with such a number as RFC 8032 says, so that what
//!   checks any Ed25519 signature checks these.
//! * The public keys of honest people are in the subgroup of prime order.
//!   The eight points of small order are no keys, nor are bytes that RFC 8032
//!   does not write for a point ([`point`]): every check of a signature
//!   refuses them, whatever the library. A point with a part of small order
//!   beside one of prime order is moved and multiplied like any other, and
//!   gives whoever made it a key that is of no use against anyone else.

use crate::backend::sha512;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::clamp_integer;
use zeroize::{ZeroizeOnDrop, Zeroizing};

pub use curve25519_dalek::scalar::Scalar;

/// A number to multiply points by, from the whole of a SHA-512 of `parts`:
/// none is more likely than another.
pub fn scalar(parts: &[&[u8]]) -> Scalar {
    Scalar::from_bytes_mod_order_wide(&Zeroizing::new(sha512(parts)))
}

/// The eight points that, added to themselves eight times at most, give the
/// neutral one, as RFC 8032 writes them. A key that is one of them would have
/// signatures that anyone can make.
const SMALL: [[u8; 32]; 8] = {
    let mut all = [[0; 32]; 8];
    // the neutral point, and the one of order 2
    all[0][0] = 1;
    all[1] = [0xff; 32];
    all[1][0] = 0xec;
    all[1][31] = 0x7f;
    // order 4: all[2] is zeros
    all[3][31] = 0x80;
    // order 8
    all[4] = [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ];
    all[5] = all[4];
    all[5][31] |= 0x80;
    all[6] = [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ];
    all[7] = all[6];
    all[7][31] |= 0x80;
    all
};

/// Whether `bytes` are one of the eight points of small order, as RFC 8032
/// writes them.
pub fn small(bytes: &[u8; 32]) -> bool {
    SMALL.contains(bytes)
}

/// The point that `bytes` are, if they are what RFC 8032 writes for a point
/// and that point is not one of small order: the only bytes that are a key.
pub fn point(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    let point = CompressedEdwardsY(*bytes).decompress()?;
    (point.compress().0 == *bytes && !small(bytes)).then_some(point)
}

/// `key + by·G`, if `key` is a point.
pub fn moved(key: &[u8; 32], by: &Scalar) -> Option<[u8; 32]> {
    Some((point(key)? + EdwardsPoint::mul_base(by)).compress().0)
}

/// `by·key`, if `key` is a point.
pub fn times(key: &[u8; 32], by: &Scalar) -> Option<[u8; 32]> {
    Some((point(key)? * by).compress().0)
}

/// The secret number of the Ed25519 key of `seed` (RFC 8032, 5.1.5).
pub fn secret_of(seed: &[u8; 32]) -> Zeroizing<Scalar> {
    let hash = Zeroizing::new(sha512(&[seed]));
    let low = Zeroizing::new(clamp_integer(*hash.first_chunk().unwrap()));
    Zeroizing::new(Scalar::from_bytes_mod_order(*low))
}

/// A key that signs as Ed25519 does, of which we have the secret number
/// rather than a seed.
#[derive(ZeroizeOnDrop)]
pub struct SigningKey {
    secret: Scalar,
    /// What its nonces are made of: as secret as the key, and used with no
    /// other.
    prefix: Zeroizing<[u8; 32]>,
    #[zeroize(skip)]
    public: [u8; 32],
}

impl SigningKey {
    pub fn new(secret: &Scalar, prefix: Zeroizing<[u8; 32]>) -> Self {
        Self {
            secret: *secret,
            prefix,
            public: EdwardsPoint::mul_base(secret).compress().0,
        }
    }

    pub fn public(&self) -> [u8; 32] {
        self.public
    }

    /// RFC 8032, 5.1.6: the same message always has the same signature.
    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        let r = Zeroizing::new(scalar(&[&self.prefix[..], msg]));
        let commitment = EdwardsPoint::mul_base(&r).compress().0;
        let challenge = scalar(&[&commitment, &self.public, msg]);
        let answer = *r + challenge * self.secret;
        let mut sig = [0; 64];
        sig[..32].copy_from_slice(&commitment);
        sig[32..].copy_from_slice(&answer.to_bytes());
        sig
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Signer, ed25519_verify};
    use crate::prims::random;

    fn hex(s: &str) -> Vec<u8> {
        let byte = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap();
        (0..s.len()).step_by(2).map(byte).collect()
    }

    /// The key that RFC 8032 makes of `seed`.
    fn rfc_key(seed: &[u8; 32]) -> SigningKey {
        let prefix = *sha512(&[seed]).last_chunk().unwrap();
        SigningKey::new(&secret_of(seed), Zeroizing::new(prefix))
    }

    /// The first three tests of RFC 8032, 7.1.
    #[test]
    fn it_signs_as_rfc_8032_says() {
        let tests = [
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
                 5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            (
                "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
                "72",
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
                 085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
            ),
            (
                "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "af82",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
                 18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ];
        for (seed, public, msg, sig) in tests {
            let key = rfc_key(&hex(seed).try_into().unwrap());
            assert_eq!(key.public().to_vec(), hex(public));
            assert_eq!(key.sign(&hex(msg)).to_vec(), hex(sig));
        }
    }

    #[test]
    fn it_signs_as_the_key_of_a_seed_does() {
        for len in [0, 1, 300] {
            let (seed, msg) = (random(), vec![7; len]);
            let (key, signer) = (rfc_key(&seed), Signer::from_seed(&seed).unwrap());
            assert_eq!(key.public(), signer.public());
            assert_eq!(key.sign(&msg), signer.sign(&msg));
        }
    }

    #[test]
    fn a_key_moved_or_multiplied_has_the_secret_moved_or_multiplied() {
        let (seed, prefix) = (random(), Zeroizing::new(random()));
        let (secret, by) = (secret_of(&seed), scalar(&[b"by"]));
        let public = Signer::from_seed(&seed).unwrap().public();
        for (key, secret) in [
            (moved(&public, &by).unwrap(), *secret + by),
            (times(&public, &by).unwrap(), *secret * by),
        ] {
            let signing = SigningKey::new(&secret, prefix.clone());
            assert_eq!(signing.public(), key);
            assert_ne!(key, public);
            let sig = signing.sign(b"msg");
            assert_eq!(ed25519_verify(&key, b"msg", &sig), Ok(()));
            assert!(ed25519_verify(&public, b"msg", &sig).is_err());
            assert!(ed25519_verify(&key, b"other", &sig).is_err());
            let other = SigningKey::new(&secret, Zeroizing::new(random())).sign(b"msg");
            assert_ne!(other, sig, "the nonce comes from the prefix");
            assert_eq!(ed25519_verify(&key, b"msg", &other), Ok(()));
        }
    }

    #[test]
    fn numbers_come_from_all_that_is_hashed() {
        assert_eq!(scalar(&[b"a", b"b"]), scalar(&[b"ab"]));
        assert_ne!(scalar(&[b"a", b"b"]), scalar(&[b"a", b"c"]));
        // all 64 bytes of SHA-512("clos"), modulo the order of the curve
        let whole = "da7941800452e84e788d94cd9b80204e2d89208e59de027968dd2a77233d3408";
        assert_eq!(scalar(&[b"hearth"]).to_bytes().to_vec(), hex(whole));
    }

    #[test]
    fn the_points_of_small_order_are_the_eight_of_the_curve() {
        use curve25519_dalek::constants::EIGHT_TORSION;
        let all = EIGHT_TORSION.map(|p| p.compress().0);
        for bytes in all {
            assert!(small(&bytes) && point(&bytes).is_none());
        }
        assert!(SMALL.iter().all(|s| all.contains(s)));
        // with one of them added, a key is still one
        let key = EdwardsPoint::mul_base(&scalar(&[b"a"]));
        assert!(point(&key.compress().0).is_some());
        for part in &EIGHT_TORSION[1..] {
            let mixed = (key + part).compress().0;
            assert!(!small(&mixed) && point(&mixed).is_some());
        }
    }

    #[test]
    fn points_of_small_order_and_points_written_otherwise_give_no_key() {
        let by = scalar(&[b"by"]);
        // the neutral point; the same with the sign of its x, which is 0;
        // the same with p added to its y
        let neutral: [u8; 32] = std::array::from_fn(|i| u8::from(i == 0));
        let mut signed = neutral;
        signed[31] = 0x80;
        let mut above = [0xff; 32];
        (above[0], above[31]) = (0xee, 0x7f);
        // y = 3 is on the curve, and so is p + 3
        let three: [u8; 32] = std::array::from_fn(|i| if i == 0 { 3 } else { 0 });
        let mut three_above = [0xff; 32];
        (three_above[0], three_above[31]) = (0xf0, 0x7f);
        assert!(point(&three).is_some());
        assert_eq!(moved(&three, &by).map(|_| ()), Some(()));
        for none in [neutral, signed, above, three_above] {
            assert!(point(&none).is_none(), "{none:02x?}");
            assert_eq!((moved(&none, &by), times(&none, &by)), (None, None));
        }
    }

    #[test]
    fn bytes_that_are_no_point_give_no_key() {
        // y = 2 is on no point of the curve
        let mut none = [0; 32];
        none[0] = 2;
        let by = scalar(&[b"by"]);
        assert_eq!((moved(&none, &by), times(&none, &by)), (None, None));
    }

    /// Whether the time that the work on secret numbers takes tells anything
    /// of them, measured as dudect does (Reparaz, Balasch and Verbauwhede,
    /// 2017): the same work is timed on one input, always the same, and on
    /// inputs drawn at random, in an order drawn at random, and Welch's t
    /// compares the two sets of times. |t| above 4.5 is taken as a sign of
    /// a difference, and above 10 as one.
    ///
    /// This shows that a difference was not seen, on this machine, with this
    /// compiler and this many samples; not that there is none. Run with
    /// `cargo test -p clos-crypto --release timing -- --ignored --nocapture
    /// --test-threads 1`, and `CLOS_TIMING_SAMPLES` for more samples than
    /// 200,000.
    mod timing;
}
