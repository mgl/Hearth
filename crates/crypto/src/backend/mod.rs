//! Primitive backends.
//!
//! Native builds use aws-lc-rs (assembly, AES-NI/VAES/ARMv8 crypto, SHA-NI).
//! The browser build (`wasm32`) uses audited pure-Rust RustCrypto/dalek
//! implementations. Both expose the same functions and produce bit-identical
//! results (checked by the tests below), so a browser and a desktop client
//! interoperate and can even share persisted state.
//!
//! Under Miri, which cannot run aws-lc's C and assembly, the tests use the
//! pure-Rust backend.

const DSA_SIGNATURE: usize = hearth_proto::SIGNATURE - 64;

#[cfg(not(any(target_arch = "wasm32", miri)))]
mod aws;
#[cfg(not(any(target_arch = "wasm32", miri)))]
pub use aws::*;

#[cfg(any(target_arch = "wasm32", test))]
mod rc;
#[cfg(any(target_arch = "wasm32", miri))]
pub use rc::*;

#[cfg(all(test, not(any(target_arch = "wasm32", miri))))]
mod cross {
    use super::{DSA_SIGNATURE, aws, rc};

    fn rnd<const N: usize>() -> [u8; N] {
        rc::random()
    }

    #[test]
    fn backends_agree() {
        for i in 0..64usize {
            let data: Vec<u8> = (0..i * 37).map(|x| x as u8).collect();
            let key = rnd::<32>();
            assert_eq!(aws::sha256(&[&data, b"x"]), rc::sha256(&[&data, b"x"]));
            assert_eq!(aws::sha512(&[&data, b"x"]), rc::sha512(&[&data, b"x"]));
            assert_eq!(aws::hmac256(&key, &data), rc::hmac256(&key, &data));
            let (mut a, mut b) = (vec![0u8; 44 + i], vec![0u8; 44 + i]);
            aws::hkdf(&key, &data, b"info", &mut a);
            rc::hkdf(&key, &data, b"info", &mut b);
            assert_eq!(a, b);

            let nonce = rnd::<12>();
            let (mut c1, mut c2) = (data.clone(), data.clone());
            aws::AeadKey::new(&key).seal(nonce, b"ad", &mut c1);
            rc::AeadKey::new(&key).seal(nonce, b"ad", &mut c2);
            assert_eq!(c1, c2);
            rc::AeadKey::new(&key).open(nonce, b"ad", &mut c1).unwrap();
            assert_eq!(c1, data);
            c2[0] ^= 1;
            assert!(rc::AeadKey::new(&key).open(nonce, b"ad", &mut c2).is_err());

            let (s1, s2) = (rnd::<32>(), rnd::<32>());
            let (p1, p2) = (
                aws::x25519_public(&s1).unwrap(),
                rc::x25519_public(&s2).unwrap(),
            );
            assert_eq!(p1, rc::x25519_public(&s1).unwrap());
            assert_eq!(
                aws::x25519(&s1, &p2).unwrap(),
                rc::x25519(&s2, &p1).unwrap()
            );

            let seed = rnd::<32>();
            let (ka, kr) = (
                aws::Signer::from_seed(&seed).unwrap(),
                rc::Signer::from_seed(&seed).unwrap(),
            );
            assert_eq!(ka.public(), kr.public());
            let sig = ka.sign(&data);
            assert_eq!(sig, kr.sign(&data));
            rc::ed25519_verify(&kr.public(), &data, &sig).unwrap();
            aws::ed25519_verify(&ka.public(), &data, &kr.sign(&data)).unwrap();
            assert!(rc::ed25519_verify(&kr.public(), b"other", &sig).is_err());
        }
        assert!(rc::x25519(&rnd::<32>(), &[0u8; 32]).is_err());
        assert!(aws::x25519(&rnd::<32>(), &[0u8; 32]).is_err());
    }

    /// Signatures made by hand on the curve ([`crate::curve`]), with a key
    /// that comes from no seed.
    #[test]
    fn backends_take_the_signatures_of_a_key_made_on_the_curve() {
        use crate::curve::{SigningKey, moved, scalar, secret_of, times};

        for i in 0..16usize {
            let msg: Vec<u8> = (0..i * 37).map(|x| x as u8).collect();
            let (seed, by, blind) = (rnd::<32>(), scalar(&[&rnd::<32>()]), scalar(&[&[i as u8]]));
            let public = aws::Signer::from_seed(&seed).unwrap().public();
            let id = moved(&public, &by).unwrap();
            let secret = (*secret_of(&seed) + by) * blind;
            let key = SigningKey::new(&secret, zeroize::Zeroizing::new(rnd()));
            assert_eq!(times(&id, &blind), Some(key.public()));
            let sig = key.sign(&msg);
            aws::ed25519_verify(&key.public(), &msg, &sig).unwrap();
            rc::ed25519_verify(&key.public(), &msg, &sig).unwrap();
            let mut bad = sig;
            bad[i * 4] ^= 1;
            for (key, msg, sig) in [
                (key.public(), &b"other"[..], &sig),
                (key.public(), &msg, &bad),
                (id, &msg, &sig),
            ] {
                assert!(aws::ed25519_verify(&key, msg, sig).is_err());
                assert!(rc::ed25519_verify(&key, msg, sig).is_err());
            }
        }
    }

    #[test]
    fn backends_agree_on_ml_dsa() {
        for i in 0..16usize {
            let msg: Vec<u8> = (0..i * 37).map(|x| x as u8).collect();
            let seed = rnd::<32>();
            let (ka, kr) = (
                aws::DsaSigner::from_seed(&seed).unwrap(),
                rc::DsaSigner::from_seed(&seed).unwrap(),
            );
            let pk = ka.public();
            assert_eq!(pk, kr.public());
            let (mut sa, mut sr) = ([0; DSA_SIGNATURE], [0; DSA_SIGNATURE]);
            ka.sign(&msg, &mut sa);
            kr.sign(&msg, &mut sr);
            assert_ne!(sa, sr, "hedged");
            for sig in [&sa, &sr] {
                aws::dsa_verify(&pk, &msg, sig).unwrap();
                rc::dsa_verify(&pk, &msg, sig).unwrap();
                let mut bad = *sig;
                // from the first byte to the last, which holds the hints
                bad[i * (DSA_SIGNATURE - 1) / 15] ^= 1;
                for (msg, sig) in [(&b"other"[..], sig), (&msg, &bad)] {
                    assert!(aws::dsa_verify(&pk, msg, sig).is_err());
                    assert!(rc::dsa_verify(&pk, msg, sig).is_err());
                }
            }
        }
    }

    fn unhex(s: &str) -> [u8; 32] {
        std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    /// Both take or refuse a signature together.
    fn agreed(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
        let (a, r) = (
            aws::ed25519_verify(pk, msg, sig).is_ok(),
            rc::ed25519_verify(pk, msg, sig).is_ok(),
        );
        assert_eq!(a, r, "key {pk:02x?}, signature {sig:02x?}");
        a
    }

    /// Signatures that follow the equation of Ed25519 without being what RFC
    /// 8032 makes: a number above the order of the curve, points written in
    /// a second way, points with a part of small order.
    #[test]
    fn backends_agree_on_signatures_that_rfc_8032_does_not_make() {
        use crate::curve::{Scalar, scalar};
        use curve25519_dalek::constants::EIGHT_TORSION;
        use curve25519_dalek::edwards::EdwardsPoint;

        let challenge = |r: &[u8; 32], a: &[u8; 32], m: &[u8]| scalar(&[r, a, m]);
        let signature = |r: [u8; 32], s: Scalar| {
            let mut sig = [0; 64];
            sig[..32].copy_from_slice(&r);
            sig[32..].copy_from_slice(&s.to_bytes());
            sig
        };
        let (r, a) = (scalar(&[b"r"]), scalar(&[b"a"]));
        let (commitment, key) = (EdwardsPoint::mul_base(&r), EdwardsPoint::mul_base(&a));
        let (rb, pk) = (commitment.compress().0, key.compress().0);
        let good = signature(rb, r + challenge(&rb, &pk, b"msg") * a);
        assert!(agreed(&pk, b"msg", &good));

        // the same answer, plus the order of the curve
        let order = unhex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010");
        let (mut above, mut carry) = (good, 0);
        for (byte, add) in above[32..].iter_mut().zip(order) {
            let sum = u16::from(*byte) + u16::from(add) + carry;
            (*byte, carry) = (sum as u8, sum >> 8);
        }
        assert_eq!(carry, 0);
        assert!(!agreed(&pk, b"msg", &above));

        // a key with a part of small order: its signatures are those of the
        // key without it, when the challenge is a multiple of that order
        for torsion in &EIGHT_TORSION[1..] {
            let mixed = (key + torsion).compress().0;
            let (mut taken, mut refused) = (0, 0);
            for n in 0..64u8 {
                let sig = signature(rb, r + challenge(&rb, &mixed, &[n]) * a);
                match agreed(&mixed, &[n], &sig) {
                    true => taken += 1,
                    false => refused += 1,
                }
            }
            assert!(taken > 0 && refused > 0, "{taken} taken");
            // a commitment that is such a point and nothing else
            let small = torsion.compress().0;
            let sig = signature(small, challenge(&small, &pk, b"msg") * a);
            assert!(!agreed(&pk, b"msg", &sig));
        }

        // the neutral point and one of order 4, written in ways that RFC
        // 8032 does not write them: as a key, then as a commitment
        for second in [
            "0100000000000000000000000000000000000000000000000000000000000080",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ] {
            let second = unhex(second);
            for n in 0..16u8 {
                assert!(!agreed(&second, &[n], &signature(rb, r)));
            }
            let sig = signature(second, challenge(&second, &pk, b"msg") * a);
            assert!(!agreed(&pk, b"msg", &sig));
        }
    }

    /// Keys that give the same secret to everyone.
    #[test]
    fn backends_refuse_the_same_x25519_keys() {
        for low in [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0100000000000000000000000000000000000000000000000000000000000000",
            "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
            "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ] {
            for top in [0, 0x80] {
                let (secret, mut key) = (rnd::<32>(), unhex(low));
                key[31] |= top;
                assert!(aws::x25519(&secret, &key).is_err(), "{low}");
                assert!(rc::x25519(&secret, &key).is_err(), "{low}");
            }
        }
        // the others give the same secret with both, however they are written
        for i in 0..64u8 {
            let (secret, mut key) = (rnd::<32>(), rnd::<32>());
            key[31] |= 0x80;
            assert_eq!(aws::x25519(&secret, &key), rc::x25519(&secret, &key));
            let mut key = [0xff; 32];
            key[0] = 0xf0 | i;
            assert_eq!(aws::x25519(&secret, &key), rc::x25519(&secret, &key));
        }
    }

    #[test]
    fn random_bytes_are_random() {
        let (a, b) = (rc::random::<32>(), rc::random::<32>());
        assert_ne!(a, [0; 32]);
        assert_ne!(a, b);
        let (a, b) = (aws::random::<32>(), aws::random::<32>());
        assert_ne!(a, [0; 32]);
        assert_ne!(a, b);
        assert_ne!(rnd::<16>(), rnd::<16>());
    }
}
