//! The code that adds a device to an identity, typed from one screen to the
//! other.
//!
//! It is 128 random bits, too many to guess, so it can be the secret that
//! protects the exchange. From it come an address on the relay, where the new
//! device writes to the one that made the code, and the keys that seal what
//! they tell each other. The relay carries the exchange and knows neither.
//! These keys come from the code alone, with no key agreement: recording the
//! exchange is of no use to a future quantum computer either.
//!
//! Whoever reads the code over a shoulder could answer in place of either
//! device. So both show six digits ([`check`]) that the user compares, and
//! that nobody can choose: each device adds a number drawn at random, and the
//! new one commits to its own before it learns the other.
//!
//! The digits also cover keys that each device makes for this one exchange
//! ([`Taker`], [`give`]). What they agree on ([`CopyKey`]) seals the way to
//! the copy of the profile: only the two devices whose digits the user
//! compared have it, whoever else has the code. It is made of X25519 and of
//! ML-KEM, and goes under the keys of the code too.

use crate::devices::Device;
use crate::identity::{Identity, IdentityKey};
use crate::prims::{Aead, KemSecret, XKeyPair, encapsulate, hkdf, random, sha256};
use crate::{CryptoError, Result};
use clos_proto::{KEM_CIPHERTEXT, KEM_PUBLIC};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use zeroize::Zeroizing;

/// Crockford's base 32: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 128 bits of secret and 2 that catch three typing mistakes out of four.
const CHARS: usize = 26;
const GROUP: usize = 5;
const NONCE: usize = 12;

/// Which way a sealed message goes: one is never taken for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// From the new device to the one that made the code.
    Ask,
    /// Back to the new device.
    Answer,
}

#[derive(Clone, PartialEq, Eq, zeroize::ZeroizeOnDrop)]
pub struct LinkCode([u8; 16]);

impl LinkCode {
    pub fn generate() -> Self {
        Self(random())
    }

    fn check(secret: &[u8; 16]) -> u128 {
        u128::from(sha256(&[b"hearth-link-check-v1", secret])[0] & 3)
    }

    /// The code to show, in groups of five characters.
    pub fn text(&self) -> Zeroizing<String> {
        let secret = u128::from_be_bytes(self.0);
        // the last character has the 3 lowest bits and the check
        let last = ((secret & 7) << 2) + Self::check(&self.0);
        let mut out = Zeroizing::new(String::with_capacity(CHARS + CHARS / GROUP));
        for i in 0..CHARS {
            if i > 0 && i % GROUP == 0 {
                out.push('-');
            }
            let five = match CHARS - 1 - i {
                0 => last,
                left => secret >> (5 * left - 2) & 31,
            };
            out.push(char::from(ALPHABET[five as usize]));
        }
        out
    }

    /// Read a code as people type it: in either case, with or without the
    /// dashes, O for 0 and I or L for 1. `None` if it is not one.
    pub fn parse(text: &str) -> Option<Self> {
        let (mut secret, mut count, mut last) = (0u128, 0, 0);
        for c in text.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let five = ALPHABET.iter().position(|a| char::from(*a) == c)? as u128;
            count += 1;
            match count {
                1..CHARS => secret = (secret << 5) + five,
                CHARS => {
                    // 125 bits so far
                    secret = (secret << 3) + (five >> 2);
                    last = five;
                }
                _ => return None,
            }
        }
        let code = Self(secret.to_be_bytes());
        (count == CHARS && Self::check(&code.0) == last & 3).then_some(code)
    }

    /// One of the keys that the code gives, named by `info`. The code is
    /// random enough to need no salt.
    fn derive(&self, info: &[u8]) -> Zeroizing<[u8; 32]> {
        let mut out = Zeroizing::new([0; 32]);
        hkdf(&[], &self.0, info, out.as_mut());
        out
    }

    /// Who receives what the new device says, while the code is shown.
    pub fn address(&self) -> Result<Identity> {
        Identity::from_seed(*self.derive(b"hearth-link-v2 address"))
    }

    /// What the new device shows a private relay, which has its hash from the
    /// main one, to be let in. It tells nothing of the code.
    pub fn ticket(&self) -> Zeroizing<[u8; 32]> {
        self.derive(b"hearth-link-v2 ticket")
    }

    fn key(&self, way: Way) -> Aead {
        Aead::new(&self.derive(match way {
            Way::Ask => b"hearth-link-v1 ask",
            Way::Answer => b"hearth-link-v1 answer",
        }))
    }

    pub fn seal(&self, way: Way, plain: &[u8]) -> Vec<u8> {
        let nonce = random::<NONCE>();
        let mut body = plain.to_vec();
        self.key(way).seal(nonce, &[], &mut body);
        [nonce.as_slice(), &body].concat()
    }

    pub fn open(&self, way: Way, sealed: &[u8]) -> Result<Vec<u8>> {
        let (nonce, body) = sealed
            .split_first_chunk::<NONCE>()
            .ok_or(CryptoError::Malformed)?;
        self.key(way).open_to_vec(*nonce, &[], body)
    }
}

/// What one device adds to the digits that both show.
pub type Share = [u8; 32];

/// What the new device says of its [`Share`] before it gives it.
pub fn commit(share: &Share) -> [u8; 32] {
    sha256(&[b"hearth-link-commit-v1", share])
}

/// The keys that a new device makes for one exchange: what is sealed for
/// them is for it alone.
pub struct Taker {
    x: XKeyPair,
    kem: KemSecret,
}

/// The public half of a [`Taker`], which the new device says first.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakerKey {
    x: [u8; 32],
    #[serde(with = "BigArray")]
    kem: [u8; KEM_PUBLIC],
}

/// What the device that made the code answers a [`TakerKey`] with.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiverKey {
    x: [u8; 32],
    #[serde(with = "BigArray")]
    ct: [u8; KEM_CIPHERTEXT],
}

/// What the two devices of an exchange agree on, and nobody else has,
/// whoever has the code: it seals what the main one gives the new one.
pub struct CopyKey(Zeroizing<[u8; 32]>);

impl Taker {
    pub fn generate() -> Self {
        Self {
            x: XKeyPair::generate(),
            kem: KemSecret::generate(),
        }
    }

    pub fn public(&self) -> TakerKey {
        TakerKey {
            x: self.x.public,
            kem: self.kem.public(),
        }
    }

    /// The key shared with the device that answered `giver`.
    pub fn key(&self, giver: &GiverKey) -> Result<CopyKey> {
        let dh = Zeroizing::new(self.x.dh(&giver.x)?);
        let ss = Zeroizing::new(self.kem.decapsulate(&giver.ct));
        Ok(CopyKey::new(&dh, &ss, &self.public(), giver))
    }
}

/// Answer the keys of a new device: what to tell it, and the key shared with
/// it then.
pub fn give(taker: &TakerKey) -> Result<(GiverKey, CopyKey)> {
    let x = XKeyPair::generate();
    let dh = Zeroizing::new(x.dh(&taker.x)?);
    let (ct, ss) = encapsulate(&taker.kem)?;
    let ss = Zeroizing::new(ss);
    let giver = GiverKey { x: x.public, ct };
    let key = CopyKey::new(&dh, &ss, taker, &giver);
    Ok((giver, key))
}

/// What the digits say of the keys of an exchange.
fn exchanged(taker: &TakerKey, giver: &GiverKey) -> [u8; 32] {
    let said: [&[u8]; 5] = [
        b"hearth-link-keys-v1",
        &taker.x,
        &taker.kem,
        &giver.x,
        &giver.ct,
    ];
    sha256(&said)
}

impl CopyKey {
    fn new(dh: &[u8; 32], ss: &[u8; 32], taker: &TakerKey, giver: &GiverKey) -> Self {
        let mut ikm = Zeroizing::new([0u8; 64]);
        ikm[..32].copy_from_slice(dh);
        ikm[32..].copy_from_slice(ss);
        let mut key = Zeroizing::new([0; 32]);
        let salt = exchanged(taker, giver);
        hkdf(&salt, ikm.as_ref(), b"hearth-link-v1 copy", key.as_mut());
        Self(key)
    }

    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let nonce = random::<NONCE>();
        let mut body = plain.to_vec();
        Aead::new(&self.0).seal(nonce, &[], &mut body);
        [nonce.as_slice(), &body].concat()
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        let (nonce, body) = sealed
            .split_first_chunk::<NONCE>()
            .ok_or(CryptoError::Malformed)?;
        Aead::new(&self.0).open_to_vec(*nonce, &[], body)
    }
}

/// The six digits that both devices show, in two groups: the same on both
/// only if each heard the other. `new` is the share of `device`, whose keys
/// for this exchange are `taker`; `main` is the share of the device that made
/// the code, whose ID is `root` and which answered `giver`.
pub fn check(
    root: &IdentityKey,
    device: &Device,
    new: &Share,
    main: &Share,
    taker: &TakerKey,
    giver: &GiverKey,
) -> String {
    let keys = device.id(root);
    let exchanged = exchanged(taker, giver);
    let said: [&[u8]; 6] = [b"hearth-link-digits-v2", root, &keys, new, main, &exchanged];
    let hash = sha256(&said);
    let n = u64::from_be_bytes(*hash.first_chunk().expect("32 bytes")) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(x: u8) -> (TakerKey, GiverKey) {
        let (kem, ct) = ([x; KEM_PUBLIC], [x; KEM_CIPHERTEXT]);
        (TakerKey { x: [x; 32], kem }, GiverKey { x: [x; 32], ct })
    }

    #[test]
    fn the_digits_follow_everything_both_devices_said() {
        let (root, other): (IdentityKey, IdentityKey) = ([1; 32], [2; 32]);
        let device = Device::of(&Identity::from_seed([3; 32]).unwrap());
        let another = Device::of(&Identity::from_seed([4; 32]).unwrap());
        let (new, main): (Share, Share) = ([5; 32], [6; 32]);
        let (taker, giver) = keys(7);
        let digits = check(&root, &device, &new, &main, &taker, &giver);
        assert_eq!(digits, check(&root, &device, &new, &main, &taker, &giver));
        let shape: Vec<_> = digits.chars().map(|c| c.is_ascii_digit()).collect();
        assert_eq!(shape, [true, true, true, false, true, true, true]);
        // each of the keys of the exchange, alone
        let mut keys = vec![(taker.clone(), giver.clone()); 4];
        keys[0].0.x[0] ^= 1;
        keys[1].0.kem[KEM_PUBLIC - 1] ^= 1;
        keys[2].1.x[31] ^= 1;
        keys[3].1.ct[0] ^= 1;
        let keys = keys
            .iter()
            .map(|(t, g)| check(&root, &device, &new, &main, t, g));
        // one chance in 111,000 each that the test fails for a real change
        let changed = [
            check(&other, &device, &new, &main, &taker, &giver),
            check(&root, &another, &new, &main, &taker, &giver),
            check(&root, &device, &main, &main, &taker, &giver),
            check(&root, &device, &new, &new, &taker, &giver),
            check(&root, &device, &main, &new, &taker, &giver),
        ];
        for changed in changed.into_iter().chain(keys) {
            assert_ne!(changed, digits);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_digits_are_those_of_a_known_exchange() {
        let device = Device::of(&Identity::from_seed([3; 32]).unwrap());
        let (taker, giver) = keys(7);
        let check = |root: u8| check(&[root; 32], &device, &[5; 32], &[6; 32], &taker, &giver);
        assert_eq!(check(1), "796 738");
        // small numbers keep their zeros: every one of 200 has 7 characters
        let mut groups = std::collections::HashSet::new();
        for digits in (0..200u8).map(check) {
            assert_eq!(digits.len(), 7, "{digits}");
            groups.extend(digits.split(' ').map(str::to_string));
        }
        assert!(groups.iter().any(|g| g.starts_with('0')));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_two_devices_of_an_exchange_share_a_key_and_nobody_else() {
        let taker = Taker::generate();
        let (giver, main) = give(&taker.public()).unwrap();
        let new = taker.key(&giver).unwrap();
        let sealed = main.seal(b"where the copy is");
        assert_eq!(new.open(&sealed).unwrap(), b"where the copy is");
        assert_ne!(main.seal(b"where the copy is"), sealed, "another nonce");
        assert!(new.open(&sealed[..NONCE - 1]).is_err());
        let mut other = sealed.clone();
        *other.last_mut().unwrap() ^= 1;
        assert!(new.open(&other).is_err());
        // another answer to the same keys, and other keys for the same answer
        let (again, others) = give(&taker.public()).unwrap();
        assert!(again != giver && others.open(&sealed).is_err());
        assert!(taker.key(&again).unwrap().open(&sealed).is_err());
        let stranger = Taker::generate();
        assert!(stranger.public() != taker.public());
        assert!(stranger.key(&giver).unwrap().open(&sealed).is_err());
        // each half of the answer counts
        let mut half = giver.clone();
        half.x = again.x;
        assert!(taker.key(&half).unwrap().open(&sealed).is_err());
        let mut half = giver.clone();
        half.ct = again.ct;
        assert!(taker.key(&half).unwrap().open(&sealed).is_err());
        // and what was said of the keys, whatever they give
        let (mut said, mut answered) = (taker.public(), giver.clone());
        said.kem[0] ^= 1;
        let (dh, ss) = ([1; 32], [2; 32]);
        let key = CopyKey::new(&dh, &ss, &taker.public(), &giver);
        let sealed = key.seal(b"x");
        assert!(CopyKey::new(&dh, &ss, &said, &giver).open(&sealed).is_err());
        answered.x[0] ^= 1;
        let other = CopyKey::new(&dh, &ss, &taker.public(), &answered);
        assert!(other.open(&sealed).is_err());
        assert!(
            CopyKey::new(&ss, &dh, &taker.public(), &giver)
                .open(&sealed)
                .is_err()
        );
        // a point that gives the same secret to everyone is no key
        let mut weak = giver.clone();
        weak.x = [0; 32];
        assert!(taker.key(&weak).is_err());
        let mut weak = taker.public();
        weak.x = [0; 32];
        assert!(give(&weak).is_err());
    }

    #[test]
    fn a_commitment_says_nothing_else_than_its_share() {
        assert_eq!(commit(&[1; 32]), commit(&[1; 32]));
        assert_ne!(commit(&[1; 32]), commit(&[2; 32]));
        assert_ne!(commit(&[1; 32]), [1; 32]);
        assert_ne!(commit(&[1; 32]), sha256(&[&[1; 32]]));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_code_is_read_as_it_is_shown() {
        let mut secrets = vec![[0; 16], [255; 16]];
        // every bit has its place
        secrets.extend((0..128).map(|i| (1u128 << i).to_be_bytes()));
        for s in secrets {
            let code = LinkCode(s);
            let text = code.text();
            assert_eq!(text.len(), CHARS + 5);
            assert!(LinkCode::parse(&text) == Some(code), "{}", *text);
        }
        assert!(LinkCode::generate() != LinkCode::generate());
    }

    #[test]
    fn a_code_is_shown_in_groups() {
        assert!(
            LinkCode([0; 16])
                .text()
                .starts_with("00000-00000-00000-00000-00000-")
        );
        assert!(
            LinkCode([255; 16])
                .text()
                .starts_with("ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ-")
        );
    }

    #[test]
    fn a_code_is_read_as_people_type_it() {
        // 0 and 1 in it, which people read as letters
        let mut secret = [0; 16];
        secret[1] = 0b0100_0000;
        let code = LinkCode(secret);
        let text = code.text();
        assert!(text.starts_with("01000-"));
        for typed in [
            text.replace('-', ""),
            text.replace('-', " \n"),
            text.to_lowercase(),
            text.replacen("01", "oI", 1),
            text.replacen("01", "Ol", 1),
        ] {
            assert!(LinkCode::parse(&typed) == Some(code.clone()), "{typed}");
        }
        let plain = text.replace('-', "");
        for wrong in [
            "",
            &plain[1..],
            &format!("{plain}0"),
            &plain.replacen('0', "U", 1),
        ] {
            assert!(LinkCode::parse(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn most_typing_mistakes_are_caught() {
        let text = LinkCode([7; 16]).text().replace('-', "");
        let (mut caught, mut all) = (0, 0);
        for i in 0..CHARS {
            for c in ALPHABET.iter().map(|c| char::from(*c)) {
                let mut typed: Vec<char> = text.chars().collect();
                if std::mem::replace(&mut typed[i], c) == c {
                    continue;
                }
                all += 1;
                let typed: String = typed.into_iter().collect();
                caught += usize::from(LinkCode::parse(&typed).is_none());
            }
        }
        assert_eq!(all, CHARS * 31);
        assert!(caught * 10 > all * 7, "{caught} of {all}");
    }

    #[test]
    fn both_devices_meet_at_the_address_of_the_code() {
        let code = LinkCode::generate();
        let again = LinkCode::parse(&code.text()).unwrap();
        let (a, b) = (code.address().unwrap(), again.address().unwrap());
        assert_eq!(a.public, b.public);
        let other = LinkCode::generate().address().unwrap();
        assert_ne!(a.public, other.public);
    }

    #[test]
    fn a_ticket_is_that_of_one_code_and_tells_no_other_key() {
        let (code, other) = (LinkCode::generate(), LinkCode::generate());
        let same = LinkCode::parse(&code.text()).unwrap();
        assert_eq!(code.ticket(), same.ticket());
        assert_ne!(code.ticket(), other.ticket());
        assert_ne!(code.ticket(), code.derive(b"hearth-link-v2 address"));
    }

    #[test]
    fn what_is_sealed_opens_with_the_code_and_one_way_only() {
        let code = LinkCode::generate();
        for (way, back) in [(Way::Ask, Way::Answer), (Way::Answer, Way::Ask)] {
            let sealed = code.seal(way, b"laptop");
            assert_ne!(sealed, code.seal(way, b"laptop"));
            assert_eq!(code.open(way, &sealed).unwrap(), b"laptop");
            assert_eq!(code.open(back, &sealed), Err(CryptoError::Decrypt));
            let other = LinkCode::generate();
            assert_eq!(other.open(way, &sealed), Err(CryptoError::Decrypt));
        }
        assert_eq!(code.open(Way::Ask, &[0; 11]), Err(CryptoError::Malformed));
    }
}
