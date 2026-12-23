//! NTLMv2 with a password ([MS-NLMP]), for the proxies that take nothing
//! better. Only what a `CONNECT` needs: no signing, no session key.

use anyhow::{Context, Result, bail};
use hmac::{Hmac, KeyInit, Mac};
use md4::{Digest, Md4};
use std::time::{SystemTime, UNIX_EPOCH};

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";
/// Unicode, target name wanted, NTLM, always sign, extended session security.
const FLAGS: u32 = 0x0008_8205;
/// The entry of the target information that holds the server's clock.
const AV_TIMESTAMP: u16 = 7;

#[derive(Clone, Debug, PartialEq)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl Credentials {
    /// The domain and the name of `DOMAIN\user`. Others, `user@domain`
    /// included, are names in full.
    fn account(&self) -> (&str, &str) {
        self.user.split_once('\\').unwrap_or(("", &self.user))
    }
}

/// The first message: what we support.
pub fn negotiate() -> Vec<u8> {
    let mut m = message(1);
    m.extend(FLAGS.to_le_bytes());
    // neither a domain nor a workstation
    m.extend([0; 16]);
    m
}

/// The answer to the server's `challenge`.
pub fn authenticate(who: &Credentials, challenge: &[u8]) -> Result<Vec<u8>> {
    let c = Challenge::parse(challenge)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    // 100 ns intervals since 1601
    let now = (now.as_secs() + 11_644_473_600) * 10_000_000;
    respond(who, &c, now, hearth_crypto::prims::random())
}

struct Challenge<'a> {
    nonce: [u8; 8],
    target_info: &'a [u8],
}

impl<'a> Challenge<'a> {
    fn parse(m: &'a [u8]) -> Result<Self> {
        if !m.starts_with(&message(2)) {
            bail!("ntlm: not a challenge");
        }
        let nonce = m.get(24..32).context("ntlm: challenge cut short")?;
        // absent from the oldest servers' challenges
        let target_info = match m.get(40..48) {
            Some(f) => {
                let len = u16::from_le_bytes([f[0], f[1]]).into();
                let at = u32::from_le_bytes([f[4], f[5], f[6], f[7]]) as usize;
                m.get(at..)
                    .and_then(|m| m.get(..len))
                    .context("ntlm: target information out of the challenge")?
            }
            None => &[],
        };
        Ok(Self {
            nonce: nonce.try_into()?,
            target_info,
        })
    }

    /// The server's clock, if it tells.
    fn timestamp(&self) -> Option<u64> {
        let mut rest = self.target_info;
        while let Some((head, tail)) = rest.split_first_chunk::<4>() {
            let id = u16::from_le_bytes([head[0], head[1]]);
            let value = tail.get(..u16::from_le_bytes([head[2], head[3]]).into())?;
            if id == AV_TIMESTAMP {
                return Some(u64::from_le_bytes(value.try_into().ok()?));
            }
            rest = &tail[value.len()..];
        }
        None
    }
}

/// The answer at the time `now`, with `ours` as the client's challenge.
fn respond(who: &Credentials, c: &Challenge, now: u64, ours: [u8; 8]) -> Result<Vec<u8>> {
    let (domain, user) = who.account();
    let key = hmac_md5(
        &Md4::digest(utf16(&who.password)),
        &[&utf16(&user.to_uppercase()), &utf16(domain)],
    );
    let time = c.timestamp();
    let mut blob = vec![1, 1, 0, 0, 0, 0, 0, 0];
    blob.extend(time.unwrap_or(now).to_le_bytes());
    blob.extend(ours);
    blob.extend([0; 4]);
    blob.extend(c.target_info);
    blob.extend([0; 4]);
    let mut nt = hmac_md5(&key, &[&c.nonce, &blob]).to_vec();
    nt.extend(blob);
    let mut lm = [0; 24];
    // left empty for a server that tells the time
    if time.is_none() {
        lm[..16].copy_from_slice(&hmac_md5(&key, &[&c.nonce, &ours]));
        lm[16..].copy_from_slice(&ours);
    }

    let mut m = message(3);
    let mut payload: Vec<u8> = Vec::new();
    // the last two: no workstation, no session key
    for field in [&lm[..], &nt, &utf16(domain), &utf16(user), &[], &[]] {
        let len = u16::try_from(field.len()).context("ntlm: field too long")?;
        m.extend(len.to_le_bytes());
        m.extend(len.to_le_bytes());
        m.extend((64 + payload.len() as u32).to_le_bytes());
        payload.extend(field);
    }
    m.extend(FLAGS.to_le_bytes());
    m.extend(payload);
    Ok(m)
}

fn message(kind: u32) -> Vec<u8> {
    [&SIGNATURE[..], &kind.to_le_bytes()].concat()
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn hmac_md5(key: &[u8], data: &[&[u8]]) -> [u8; 16] {
    let mut mac = Hmac::<md5::Md5>::new_from_slice(key).expect("any key length");
    for d in data {
        mac.update(d);
    }
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A challenge with this target information.
    pub fn challenge(target_info: &[u8]) -> Vec<u8> {
        let mut m = message(2);
        m.extend([0; 8]); // target name
        m.extend(FLAGS.to_le_bytes());
        m.extend(0xefcd_ab89_6745_2301_u64.to_le_bytes());
        m.extend([0; 8]);
        let len = (target_info.len() as u16).to_le_bytes();
        m.extend([len, len].concat());
        m.extend(48u32.to_le_bytes());
        m.extend(target_info);
        m
    }

    fn entry(id: u16, value: &[u8]) -> Vec<u8> {
        let len = value.len() as u16;
        [&id.to_le_bytes()[..], &len.to_le_bytes(), value].concat()
    }

    fn user(user: &str) -> Credentials {
        Credentials {
            user: user.into(),
            password: "Password".into(),
        }
    }

    /// The field `n` of an authenticate message.
    fn field(m: &[u8], n: usize) -> &[u8] {
        let f = &m[12 + 8 * n..][..8];
        assert_eq!(f[..2], f[2..4], "length and room");
        let at = u32::from_le_bytes(f[4..].try_into().unwrap()) as usize;
        &m[at..][..u16::from_le_bytes([f[0], f[1]]).into()]
    }

    /// The example of [MS-NLMP] 4.2.4.
    #[test]
    fn answers_as_in_the_specification() {
        let info = [
            entry(2, &utf16("Domain")),
            entry(1, &utf16("Server")),
            entry(0, &[]),
        ]
        .concat();
        let c = challenge(&info);
        let c = Challenge::parse(&c).unwrap();
        let m = respond(&user("Domain\\User"), &c, 0, [0xaa; 8]).unwrap();
        assert_eq!(m[..12], *b"NTLMSSP\0\x03\0\0\0");
        assert_eq!(m[60..64], [0x05, 0x82, 0x08, 0]);
        let lm = 0x86c35097ac9cec102554764a57cccc19_u128.to_be_bytes();
        assert_eq!(field(&m, 0), [&lm[..], &[0xaa; 8]].concat());
        let proof = 0x68cd0ab851e51c96aabc927bebef6a1c_u128.to_be_bytes();
        let nt = field(&m, 1);
        assert_eq!(nt[..16], proof);
        assert_eq!(nt[16..24], [1, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(nt[24..32], [0; 8]);
        assert_eq!(nt[32..40], [0xaa; 8]);
        assert_eq!(nt[40..], [&[0; 4], &info[..], &[0; 4]].concat());
        assert_eq!(field(&m, 2), utf16("Domain"));
        assert_eq!(field(&m, 3), utf16("User"));
        assert!(field(&m, 4).is_empty());
        assert!(field(&m, 5).is_empty());
        assert_eq!(m.len(), 64 + 24 + nt.len() + 12 + 8);
    }

    #[test]
    fn takes_the_time_of_the_server() {
        let info = [entry(2, b"xy"), entry(7, &[7; 8]), entry(0, &[])].concat();
        let m = authenticate(&user("user@corp.example"), &challenge(&info)).unwrap();
        assert_eq!(field(&m, 0), [0; 24]);
        assert_eq!(field(&m, 1)[24..32], [7; 8]);
        assert!(field(&m, 2).is_empty());
        assert_eq!(field(&m, 3), utf16("user@corp.example"));

        let m = authenticate(&user("u"), &challenge(&[])).unwrap();
        let time = u64::from_le_bytes(field(&m, 1)[24..32].try_into().unwrap());
        // the years 2020 and 2100
        assert!((132_223_104_000_000_000..157_469_184_000_000_000).contains(&time));
        assert_ne!(field(&m, 0), [0; 24]);
    }

    #[test]
    fn asks_for_what_it_supports() {
        assert_eq!(
            negotiate(),
            [
                b"NTLMSSP\0\x01\0\0\0".as_slice(),
                &[0x05, 0x82, 0x08, 0],
                &[0; 16]
            ]
            .concat()
        );
    }

    #[test]
    fn refuses_broken_challenges() {
        let info = entry(2, b"abcd");
        let c = challenge(&info);
        let ok = |c: &[u8]| authenticate(&user("u"), c).is_ok();
        assert!(ok(&c));
        assert!(!ok(&negotiate()));
        assert!(!ok(&c[..31]));
        // no room for target information, then some that is cut short
        assert!(ok(&c[..32]));
        assert!(ok(&c[..47]));
        assert!(!ok(&c[..c.len() - 1]));
        // entries cut short tell no time
        for info in [&[7, 0, 9, 0, 1][..], &[7, 0, 1, 0, 1], &[7, 0, 0]] {
            let c = challenge(info);
            assert_eq!(Challenge::parse(&c).unwrap().timestamp(), None);
        }
        assert!(!ok(&challenge(&[0; 65_520])), "longer than a field");
    }
}
