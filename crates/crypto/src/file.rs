//! Attachment encryption. A file is sealed once, with a random key, then
//! stored on the relay as an opaque blob; the key travels inside the
//! end-to-end encrypted message that announces the file.
//!
//! The file is cut into chunks of [`CHUNK`] bytes, each sealed with
//! AES-256-GCM under a key derived from the file key. The nonce holds the
//! chunk index and the associated data the chunk count, so the relay can
//! neither reorder, swap, drop nor append chunks without the recipient
//! noticing. A sealed chunk is [`SEALED_CHUNK`] bytes (the last one may be
//! shorter): the relay can split the blob at the same boundaries without
//! knowing anything about the file.

use crate::prims::{Aead, hkdf};
use crate::{CryptoError, Result};
use zeroize::Zeroize;

/// Plaintext bytes per chunk.
pub const CHUNK: usize = 64 * 1024 - 16;
/// Bytes per sealed chunk (plaintext plus the 16-byte tag): 64 KiB.
pub const SEALED_CHUNK: usize = CHUNK + 16;
/// Largest file, before encryption.
pub const MAX_FILE: u64 = 100 * 1024 * 1024;

const LABEL: &[u8] = b"hearth-file-v1";

/// Chunks of a file of `size` bytes (an empty file has one, empty, chunk).
pub fn chunk_count(size: u64) -> u32 {
    size.div_ceil(CHUNK as u64).max(1) as u32
}

/// Size of the blob that holds a file of `size` bytes once sealed.
pub fn sealed_size(size: u64) -> u64 {
    size + 16 * u64::from(chunk_count(size))
}

/// Plaintext range of chunk `index` in a file of `size` bytes.
pub fn chunk_range(size: u64, index: u32) -> std::ops::Range<usize> {
    let start = (index as usize * CHUNK).min(size as usize);
    start..(start + CHUNK).min(size as usize)
}

/// The AEAD of one file.
pub struct FileCipher {
    aead: Aead,
    count: u32,
}

impl FileCipher {
    /// `key` is the file's random key; `size` its length before encryption.
    pub fn new(key: &[u8; 32], size: u64) -> Self {
        let mut k = [0u8; 32];
        hkdf(&[], key, LABEL, &mut k);
        let aead = Aead::new(&k);
        k.zeroize();
        Self {
            aead,
            count: chunk_count(size),
        }
    }

    pub fn chunks(&self) -> u32 {
        self.count
    }

    fn nonce(index: u32) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[8..].copy_from_slice(&index.to_be_bytes());
        n
    }

    fn aad(&self, index: u32) -> [u8; 22] {
        let mut a = [0u8; 22];
        a[..14].copy_from_slice(LABEL);
        a[14..18].copy_from_slice(&index.to_be_bytes());
        a[18..].copy_from_slice(&self.count.to_be_bytes());
        a
    }

    pub fn seal(&self, index: u32, plain: &[u8]) -> Vec<u8> {
        debug_assert!(index < self.count && plain.len() <= CHUNK);
        let mut buf = Vec::with_capacity(plain.len() + 16);
        buf.extend_from_slice(plain);
        self.aead
            .seal(Self::nonce(index), &self.aad(index), &mut buf);
        buf
    }

    pub fn open(&self, index: u32, sealed: &[u8]) -> Result<Vec<u8>> {
        if index >= self.count || sealed.len() > SEALED_CHUNK {
            return Err(CryptoError::Malformed);
        }
        self.aead
            .open_to_vec(Self::nonce(index), &self.aad(index), sealed)
    }

    /// Seal a whole file into one blob.
    pub fn seal_all(&self, plain: &[u8]) -> Vec<u8> {
        let size = plain.len() as u64;
        let mut out = Vec::with_capacity(sealed_size(size) as usize);
        for i in 0..self.count {
            out.extend_from_slice(&self.seal(i, &plain[chunk_range(size, i)]));
        }
        out
    }

    /// Open a whole blob of a file of `size` bytes.
    pub fn open_all(&self, blob: &[u8], size: u64) -> Result<Vec<u8>> {
        if blob.len() as u64 != sealed_size(size) {
            return Err(CryptoError::Malformed);
        }
        let mut out = Vec::with_capacity(size as usize);
        for (i, sealed) in blob.chunks(SEALED_CHUNK).enumerate() {
            out.extend_from_slice(&self.open(i as u32, sealed)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prims::random;

    fn file(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    #[test]
    fn sizes() {
        assert_eq!(SEALED_CHUNK, 65_536);
        assert_eq!(chunk_count(0), 1);
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(CHUNK as u64), 1);
        assert_eq!(chunk_count(CHUNK as u64 + 1), 2);
        assert_eq!(sealed_size(0), 16);
        assert_eq!(sealed_size(CHUNK as u64), SEALED_CHUNK as u64);
        assert_eq!(sealed_size(CHUNK as u64 + 1), SEALED_CHUNK as u64 + 17);
        assert_eq!(chunk_range(10, 0), 0..10);
        assert_eq!(chunk_range(CHUNK as u64 + 5, 1), CHUNK..CHUNK + 5);
        // the largest file still fits the relay's blob limit
        assert!(sealed_size(MAX_FILE) <= hearth_proto::MAX_BLOB);
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn round_trip_at_chunk_boundaries() {
        let key = random::<32>();
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17] {
            let f = file(len);
            let c = FileCipher::new(&key, len as u64);
            let blob = c.seal_all(&f);
            assert_eq!(blob.len() as u64, sealed_size(len as u64), "{len}");
            assert_eq!(c.open_all(&blob, len as u64).unwrap(), f, "{len}");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn tampering_is_detected() {
        let key = random::<32>();
        let len = 2 * CHUNK + 100;
        let f = file(len);
        let c = FileCipher::new(&key, len as u64);
        let blob = c.seal_all(&f);
        let chunks: Vec<&[u8]> = blob.chunks(SEALED_CHUNK).collect();
        // flipped bit
        let mut bad = blob.clone();
        bad[SEALED_CHUNK + 5] ^= 1;
        assert!(c.open_all(&bad, len as u64).is_err());
        // swapped chunks
        assert!(c.open(0, chunks[1]).is_err());
        // a chunk from a file with fewer chunks (truncation)
        let short = FileCipher::new(&key, CHUNK as u64 * 2);
        assert!(short.open(1, chunks[1]).is_err());
        // dropped last chunk, or an extra one
        assert!(c.open_all(&blob[..2 * SEALED_CHUNK], len as u64).is_err());
        assert!(c.open(3, chunks[2]).is_err());
        // another key
        assert!(
            FileCipher::new(&random(), len as u64)
                .open(0, chunks[0])
                .is_err()
        );
        assert_eq!(c.open(2, chunks[2]).unwrap(), &f[2 * CHUNK..]);
        assert!(c.open(0, &[0u8; SEALED_CHUNK + 1]).is_err());
    }

    #[test]
    fn known_answer() {
        // fixed key and content: the format must not change by accident
        let c = FileCipher::new(&[7; 32], 3);
        let sealed = c.seal(0, b"abc");
        assert_eq!(sealed.len(), 19);
        assert_eq!(
            sealed,
            [
                0xbf, 0xf9, 0x26, 0x1f, 0x91, 0x47, 0x6b, 0x28, 0xfd, 0xca, 0x92, 0xac, 0x0f, 0xea,
                0x8a, 0xd2, 0xd9, 0x79, 0x2c
            ]
        );
    }

    #[test]
    fn limits_and_counts() {
        assert_eq!(MAX_FILE, 100 << 20, "100 MiB, as documented");
        let c = FileCipher::new(&[7; 32], 2 * CHUNK as u64 + 1);
        assert_eq!(c.chunks(), 3);
        // out of range, or too long for a chunk: refused before decrypting
        let sealed = c.seal(2, b"x");
        assert_eq!(c.open(3, &sealed), Err(CryptoError::Malformed));
        assert_eq!(
            c.open(0, &[0u8; SEALED_CHUNK + 1]),
            Err(CryptoError::Malformed)
        );
        assert_eq!(c.open(0, &sealed), Err(CryptoError::Decrypt));
    }

    #[test]
    fn known_answer_past_the_first_chunk() {
        // the chunk index is the nonce: chunk 1 has its own keystream.
        // Checked against an independent AES-256-GCM and HKDF-SHA256.
        let c = FileCipher::new(&[7; 32], CHUNK as u64 + 3);
        let sealed = c.seal(1, b"abc");
        assert_eq!(
            sealed,
            [
                0x94, 0x7a, 0x43, 0x65, 0xd4, 0x9f, 0x88, 0xf9, 0x79, 0x1e, 0x5b, 0xd4, 0xad, 0x74,
                0x24, 0x67, 0xba, 0x3f, 0xdf
            ]
        );
    }
}
