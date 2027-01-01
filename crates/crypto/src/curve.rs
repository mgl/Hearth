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
//!   Nothing here refuses the others: a point with a part of small order is
//!   moved and multiplied like any other, and gives whoever made it a key
//!   that is of no use against anyone else.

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

fn point(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    CompressedEdwardsY(*bytes).decompress()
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
        // all 64 bytes of SHA-512("hearth"), modulo the order of the curve
        let whole = "da7941800452e84e788d94cd9b80204e2d89208e59de027968dd2a77233d3408";
        assert_eq!(scalar(&[b"hearth"]).to_bytes().to_vec(), hex(whole));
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
    /// `cargo test -p hearth-crypto --release timing -- --ignored --nocapture
    /// --test-threads 1`, and `HEARTH_TIMING_SAMPLES` for more samples than
    /// 200,000.
    mod timing {
        use super::*;
        use std::hint::black_box;
        use std::time::Instant;

        /// The highest |t| that is not taken as a difference.
        const SAME: f64 = 10.0;

        fn samples() -> usize {
            let asked = std::env::var("HEARTH_TIMING_SAMPLES").ok();
            asked.and_then(|n| n.parse().ok()).unwrap_or(200_000)
        }

        /// Welch's t of two sets of times, and the difference of their means.
        fn welch(sets: &[Vec<f64>; 2]) -> (f64, f64) {
            let stats = sets.each_ref().map(|set| {
                let n = set.len() as f64;
                let mean = set.iter().sum::<f64>() / n;
                let var = set.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
                (mean, var / n)
            });
            let [(fixed, a), (random, b)] = stats;
            ((random - fixed) / (a + b).sqrt(), random - fixed)
        }

        /// The highest |t| between the times of `work` on what `fixed` gives
        /// and on what `drawn` gives: over all the times, then without the
        /// longest ones, which are mostly the machine doing something else.
        fn t_of<I>(
            name: &str,
            fixed: impl Fn() -> I,
            drawn: impl Fn() -> I,
            work: impl Fn(&I),
        ) -> f64 {
            let n = samples();
            let classes: Vec<bool> = (0..n).map(|_| random::<1>()[0] & 1 == 1).collect();
            let make = |&class: &bool| if class { drawn() } else { fixed() };
            let inputs: Vec<I> = classes.iter().map(make).collect();
            for input in inputs.iter().take(1000) {
                work(black_box(input));
            }
            let time = |input: &I| {
                let start = Instant::now();
                work(black_box(input));
                start.elapsed().as_nanos() as f64
            };
            let times: Vec<f64> = inputs.iter().map(time).collect();
            let mut sorted = times.clone();
            sorted.sort_by(f64::total_cmp);
            let mut worst: f64 = 0.0;
            let mut line = format!("{name}: {n} samples, median {} ns;", sorted[n / 2]);
            for kept in [100, 99, 95, 90, 75, 50] {
                let most = sorted[(n * kept / 100).min(n - 1)];
                let mut sets = [Vec::new(), Vec::new()];
                for (time, class) in times.iter().zip(&classes) {
                    if *time <= most {
                        sets[usize::from(*class)].push(*time);
                    }
                }
                if sets.iter().any(|set| set.len() < 2) {
                    continue;
                }
                let (t, ns) = welch(&sets);
                line += &format!(" {kept}%: t={t:+.2} ({ns:+.1} ns)");
                worst = worst.max(t.abs());
            }
            println!("{line}");
            worst
        }

        fn any() -> Scalar {
            scalar(&[&random::<32>()])
        }

        /// One that is not like the others, and one that is.
        fn fixed() -> [(&'static str, Scalar); 3] {
            [
                ("one", Scalar::ONE),
                ("minus one", -Scalar::ONE),
                ("a number", scalar(&[b"fixed"])),
            ]
        }

        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_to_make_a_key_tells_nothing_of_its_secret_number() {
            for (name, secret) in fixed() {
                let name = format!("SigningKey::new, {name} against random");
                let work = |secret: &Scalar| {
                    black_box(SigningKey::new(secret, Zeroizing::new([0; 32])));
                };
                assert!(t_of(&name, || secret, any, work) < SAME);
            }
        }

        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_to_sign_tells_nothing_of_the_key() {
            for (name, secret) in fixed() {
                let name = format!("SigningKey::sign, key {name} against random keys");
                let fixed = || SigningKey::new(&secret, Zeroizing::new([7; 32]));
                let any = || SigningKey::new(&any(), Zeroizing::new(random()));
                let work = |key: &SigningKey| {
                    black_box(key.sign(b"a message of the usual kind"));
                };
                assert!(t_of(&name, fixed, any, work) < SAME);
            }
            // one key: the nonce changes with the message
            let key = SigningKey::new(&any(), Zeroizing::new(random()));
            let name = "SigningKey::sign, one message against random ones";
            let work = |msg: &[u8; 32]| {
                black_box(key.sign(msg));
            };
            assert!(t_of(name, || [7; 32], random, work) < SAME);
        }

        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_to_read_a_seed_tells_nothing_of_it() {
            let work = |seed: &[u8; 32]| {
                black_box(secret_of(seed));
            };
            let name = "secret_of, one seed against random";
            assert!(t_of(name, || [7; 32], random, work) < SAME);
        }

        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_to_multiply_a_key_tells_nothing_of_the_number() {
            let key = EdwardsPoint::mul_base(&any()).compress().0;
            for (name, by) in fixed() {
                let name = format!("times, by {name} against random");
                let work = |by: &Scalar| {
                    black_box(times(&key, by));
                };
                assert!(t_of(&name, || by, any, work) < SAME);
            }
        }

        /// What an ID's secret number is made with, and a signature's answer:
        /// 256 times each, as one is too short to time.
        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_to_add_and_multiply_numbers_tells_nothing_of_them() {
            for (name, secret) in fixed() {
                let name = format!("256 of r + c*s, s {name} against random");
                let (r, c) = (any(), any());
                let work = |secret: &Scalar| {
                    for _ in 0..256 {
                        black_box(black_box(r) + black_box(c) * black_box(secret));
                    }
                };
                assert!(t_of(&name, || secret, any, work) < SAME);
            }
        }

        /// The measure does see a difference where there is one: in what the
        /// curve has for public numbers only.
        #[test]
        #[ignore = "a measure, which takes minutes and a quiet machine"]
        fn the_time_of_what_is_made_for_public_numbers_does_tell() {
            let point = EdwardsPoint::mul_base(&any());
            let zero = Scalar::ZERO;
            let work = |by: &Scalar| {
                black_box(EdwardsPoint::vartime_double_scalar_mul_basepoint(
                    by, &point, &zero,
                ));
            };
            let name = "vartime_double_scalar_mul_basepoint, by one against random";
            assert!(t_of(name, || Scalar::ONE, any, work) > SAME);
        }
    }
}
