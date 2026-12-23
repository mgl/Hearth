//! The secret that the relays of a cluster share. All that must be the same
//! on every relay derives from it, so nothing has to be copied around.

use anyhow::{Context, Result, ensure};
use hearth_crypto::prims::hkdf;
use std::path::Path;

const MIN_LEN: usize = 32;

#[derive(Clone)]
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn read(path: &Path) -> Result<Self> {
        let of = || format!("cluster.secret {}", path.display());
        let text = std::fs::read(path).with_context(of)?;
        Self::new(text.trim_ascii()).with_context(of)
    }

    pub fn new(secret: &[u8]) -> Result<Self> {
        ensure!(
            secret.len() >= MIN_LEN,
            "shorter than {MIN_LEN} characters, make one with `openssl rand -hex 32`"
        );
        Ok(Self(secret.to_vec()))
    }

    /// The key for `purpose`; `number` tells apart those of the same purpose.
    pub fn key(&self, purpose: &str, number: i64) -> [u8; 32] {
        let label = b"hearth-cluster-v1 ";
        let info = [label, purpose.as_bytes(), &number.to_be_bytes()].concat();
        let mut key = [0; 32];
        hkdf(&[], &self.0, &info, &mut key);
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relays_with_the_same_secret_have_the_same_keys() {
        let text: String = hearth_crypto::identity_to_string(&hearth_crypto::prims::random());
        let path = std::env::temp_dir().join(format!("hearth-secret-{}", std::process::id()));
        std::fs::write(&path, format!("{text}{text}\n")).unwrap();
        let read = Secret::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let same = Secret::new(format!("{text}{text}").as_bytes()).unwrap();
        assert_eq!(read.key("a", 1), same.key("a", 1));
        assert_ne!(read.key("a", 1), read.key("a", 2));
        assert_ne!(read.key("a", 1), read.key("b", 1));
        let other = Secret::new(&[text.as_bytes(), &[b'x'; 32]].concat()).unwrap();
        assert_ne!(read.key("a", 1), other.key("a", 1));
        assert!(Secret::read(&path).is_err(), "no such file");
    }

    #[test]
    fn a_short_secret_is_refused() {
        assert!(Secret::new(&[b'x'; 31]).is_err());
        assert!(Secret::new(&[b'x'; 32]).is_ok());
    }
}
