//! The code that adds a device to an identity, typed from one screen to the
//! other.
//!
//! It is 128 random bits, too many to guess, so it can be the secret that
//! protects the exchange. From it come an address on the relay, where the new
//! device writes to the one that made the code, and the keys that seal what
//! they tell each other. The relay carries the exchange and knows neither.
//! These keys come from the code alone, with no key agreement: recording the
//! exchange is of no use to a future quantum computer either.

use crate::identity::Identity;
use crate::prims::{Aead, XKeyPair, hkdf, random, sha256};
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
        let x = XKeyPair::from_secret(*self.derive(b"hearth-link-v1 address x25519"))?;
        Identity::from_parts(*self.derive(b"hearth-link-v1 address ed25519"), x)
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!((a.public, a.x.public), (b.public, b.x.public));
        let other = LinkCode::generate().address().unwrap();
        assert_ne!(a.public, other.public);
        assert_ne!(a.x.public, other.x.public);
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
