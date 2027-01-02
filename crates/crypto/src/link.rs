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

use crate::devices::Device;
use crate::identity::{Identity, IdentityKey};
use crate::prims::{Aead, hkdf, random, sha256};
use crate::{CryptoError, Result};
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

/// The six digits that both devices show, in two groups: the same on both
/// only if each heard the other. `new` is the share of `device`, `main` that
/// of the device that made the code, whose ID is `root`.
pub fn check(root: &IdentityKey, device: &Device, new: &Share, main: &Share) -> String {
    let keys = device.id(root);
    let hash = sha256(&[b"hearth-link-digits-v1", root, &keys, new, main]);
    let n = u64::from_be_bytes(*hash.first_chunk().expect("32 bytes")) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digits_follow_everything_both_devices_said() {
        let (root, other): (IdentityKey, IdentityKey) = ([1; 32], [2; 32]);
        let device = Device::of(&Identity::from_seed([3; 32]).unwrap());
        let another = Device::of(&Identity::from_seed([4; 32]).unwrap());
        let (new, main): (Share, Share) = ([5; 32], [6; 32]);
        let digits = check(&root, &device, &new, &main);
        assert_eq!(digits, check(&root, &device, &new, &main));
        let shape: Vec<_> = digits.chars().map(|c| c.is_ascii_digit()).collect();
        assert_eq!(shape, [true, true, true, false, true, true, true]);
        // one chance in 166,000 each that the test fails for a real change
        for changed in [
            check(&other, &device, &new, &main),
            check(&root, &another, &new, &main),
            check(&root, &device, &main, &main),
            check(&root, &device, &new, &new),
            check(&root, &device, &main, &new),
        ] {
            assert_ne!(changed, digits);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_digits_are_those_of_a_known_exchange() {
        let device = Device::of(&Identity::from_seed([3; 32]).unwrap());
        assert_eq!(check(&[1; 32], &device, &[5; 32], &[6; 32]), "347 788");
        // small numbers keep their zeros: every one of 200 has 7 characters
        let short = (0..200u8).map(|i| check(&[i; 32], &device, &[5; 32], &[6; 32]));
        let mut groups = std::collections::HashSet::new();
        for digits in short {
            assert_eq!(digits.len(), 7, "{digits}");
            groups.extend(digits.split(' ').map(str::to_string));
        }
        assert!(groups.iter().any(|g| g.starts_with('0')));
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
