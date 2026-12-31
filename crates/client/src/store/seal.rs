//! The encryption of a profile.

use super::formats::{self, Reader, VERSION};
use super::history::{self, Changes, PageId, Pages};
use super::{IdentityKey, state::State};
use anyhow::{Context, Result, bail};
use hearth_crypto::prims::{Aead, random};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// What a state starts with, before the version of its format.
const NAME: &[u8] = b"HRTH";

/// Why a profile did not open, when the right passphrase opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Locked {
    #[error("this profile is locked with a passphrase")]
    NeedsPassphrase,
    #[error("wrong passphrase")]
    WrongPassphrase,
}

impl Locked {
    /// The lock an error reports, from the error or from its text (the
    /// browser's client worker reports errors as text).
    pub fn of(error: &str) -> Option<Self> {
        [Self::NeedsPassphrase, Self::WrongPassphrase]
            .into_iter()
            .find(|l| error == l.to_string())
    }
}

/// The profile is whole, but it has the format of a newer version, or of one
/// too old to be read.
#[derive(Debug, thiserror::Error)]
#[error("this profile was made by another version of Hearth")]
pub struct OtherVersion;

impl OtherVersion {
    /// Whether an error reports it, from its text as [`Locked::of`].
    pub fn is(error: &str) -> bool {
        error == Self.to_string()
    }
}

/// The identity of a backup is that of another profile of the app: twice, one
/// would put the other offline.
#[derive(Debug, thiserror::Error)]
#[error("this identity is already here")]
pub struct AlreadyHere;

/// Encryption parameters of a profile.
pub struct Sealer {
    key: Zeroizing<[u8; 32]>,
    kdf: u8,
    salt: [u8; 16],
}

/// A state decrypted, in the format of the version that saved it.
pub(super) struct Saved {
    /// Those that hold its messages.
    pub pages: Pages,
    /// With the list of the pages, up to `start`.
    state: Zeroizing<Vec<u8>>,
    start: usize,
    read: Reader,
}

impl Saved {
    /// The state in the format of today, with what `page` finds in its pages,
    /// and those, to save what changes from them.
    pub fn read(
        mut self,
        mut page: impl FnMut(&PageId) -> Result<Vec<u8>>,
    ) -> Result<(Pages, State)> {
        let st = (self.read)(&self.state[self.start..], &mut self.pages, &mut page)?;
        Ok((self.pages, st))
    }

    /// The state as encoded, with the list of the pages.
    #[cfg(test)]
    pub fn encoded(&self) -> Vec<u8> {
        self.state.to_vec()
    }
}

pub(super) fn argon2_key(pass: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    let params =
        argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut k = Zeroizing::new([0u8; 32]);
    a.hash_password_into(pass.as_bytes(), salt, k.as_mut())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(k)
}

/// What seals backups made without the user: the key that their passphrase
/// gives, once. Kept out of logs, wiped when dropped.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupKey {
    key: [u8; 32],
    salt: [u8; 16],
}

impl BackupKey {
    /// It takes a moment (Argon2id).
    pub fn new(passphrase: &str) -> Result<Self> {
        anyhow::ensure!(!passphrase.is_empty(), "a backup needs a passphrase");
        let salt = random::<16>();
        let key = *argon2_key(passphrase, &salt)?;
        Ok(Self { key, salt })
    }

    /// Whether `passphrase` opens what it seals. It takes a moment too.
    pub fn opens_with(&self, passphrase: &str) -> bool {
        argon2_key(passphrase, &self.salt).is_ok_and(|k| *k == self.key)
    }

    pub(super) fn sealer(&self) -> Sealer {
        Sealer {
            key: Zeroizing::new(self.key),
            kdf: 1,
            salt: self.salt,
        }
    }
}

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BackupKey(…)")
    }
}

impl Drop for BackupKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.key);
    }
}

impl Sealer {
    /// A key derived from `passphrase`, or without one a random key, to
    /// store apart from the state ([`Sealer::stored_key`]).
    pub(super) fn create(passphrase: Option<&str>) -> Result<Self> {
        let salt = random::<16>();
        Ok(match passphrase.filter(|p| !p.is_empty()) {
            Some(p) => Self {
                key: argon2_key(p, &salt)?,
                kdf: 1,
                salt,
            },
            None => Self {
                key: Zeroizing::new(random::<32>()),
                kdf: 0,
                salt,
            },
        })
    }

    /// The key to store beside the state, unless a passphrase gives it.
    pub(super) fn stored_key(&self) -> Option<&[u8; 32]> {
        (self.kdf == 0).then_some(&*self.key)
    }

    /// Whether a passphrase protects the profile.
    pub fn has_passphrase(&self) -> bool {
        self.kdf == 1
    }

    /// Whether `passphrase` is the one that protects the profile.
    pub fn opens_with(&self, passphrase: &str) -> bool {
        self.has_passphrase() && argon2_key(passphrase, &self.salt).is_ok_and(|k| k == self.key)
    }

    /// Names the key: each has another.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn salt(&self) -> &[u8; 16] {
        &self.salt
    }

    /// Existing profile: derive the key or load the one with this salt, and
    /// decrypt the state.
    pub(super) fn open(
        bytes: &[u8],
        passphrase: Option<&str>,
        key: impl FnOnce(&[u8; 16]) -> Option<Vec<u8>>,
    ) -> Result<(Self, Saved)> {
        if bytes.len() < 5 + 1 + 16 + 12 + 16 || !bytes.starts_with(NAME) {
            bail!("state file corrupted");
        }
        let read = formats::format(bytes[4]).ok_or(OtherVersion)?.read;
        let kdf = bytes[5];
        let salt: [u8; 16] = bytes[6..22].try_into().unwrap();
        let nonce: [u8; 12] = bytes[22..34].try_into().unwrap();
        let key = match (kdf, passphrase) {
            (1, Some(p)) => argon2_key(p, &salt)?,
            (1, None) => bail!(Locked::NeedsPassphrase),
            (0, _) => {
                let k = key(&salt).context("missing state key")?;
                Zeroizing::new(k.as_slice().try_into().context("bad state key")?)
            }
            _ => bail!("unknown key derivation"),
        };
        let pt = Aead::new(&key)
            .open_to_vec(nonce, &bytes[..22], &bytes[34..])
            .map_err(|_| match kdf {
                1 => anyhow::anyhow!(Locked::WrongPassphrase),
                _ => anyhow::anyhow!("cannot decrypt the state with its key"),
            })?;
        let state = Zeroizing::new(pt);
        let (pages, rest) = postcard::take_from_bytes(&state).map_err(|_| OtherVersion)?;
        let start = state.len() - rest.len();
        let saved = Saved {
            pages,
            state,
            start,
            read,
        };
        Ok((Self { key, kdf, salt }, saved))
    }

    /// What [`State::backup`] made, unless it is that of an identity among
    /// `here` ([`AlreadyHere`]).
    pub(super) fn open_backup(
        backup: &[u8],
        passphrase: &str,
        here: &[IdentityKey],
    ) -> Result<(Self, State)> {
        let (sealer, saved) = Self::open(backup, Some(passphrase), |_| None)?;
        anyhow::ensure!(saved.pages.is_empty(), "this is a profile, not a backup");
        let (_, mut st) = saved.read(|_| bail!("a backup has no pages"))?;
        anyhow::ensure!(!here.contains(&st.me), AlreadyHere);
        st.start_as_a_backup();
        Ok((sealer, st))
    }

    /// What to write for `st`, when the last state saved went with the pages
    /// `saved` (fast, on the caller's thread).
    pub(super) fn save(&self, saved: &Pages, st: &mut State) -> Result<(Vec<u8>, Changes)> {
        let changes = Changes::since(saved, st)?;
        let state = self.seal(history::encode(&changes.pages, st)?);
        Ok((state, changes))
    }

    /// Encrypts `body` in place.
    pub(super) fn seal(&self, body: Vec<u8>) -> Vec<u8> {
        self.seal_as(VERSION, body)
    }

    /// The same for a body in the format `version`.
    pub(super) fn seal_as(&self, version: u8, mut body: Vec<u8>) -> Vec<u8> {
        let nonce = random::<12>();
        let mut out = Vec::with_capacity(body.len() + 64);
        out.extend_from_slice(NAME);
        out.push(version);
        out.push(self.kdf);
        out.extend_from_slice(&self.salt);
        Aead::new(&self.key).seal(nonce, &out, &mut body);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        out
    }
}
