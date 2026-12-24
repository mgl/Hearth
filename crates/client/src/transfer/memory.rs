//! The files last sent or opened, in memory.

use hearth_proto::BlobId;
use std::collections::VecDeque;
use std::sync::Arc;

/// Plaintext kept in memory for files sent or opened.
const MEMORY_CACHE: usize = 128 << 20;

/// Plaintext of recent files, most recent last.
#[derive(Default)]
pub struct MemoryCache {
    files: VecDeque<(BlobId, Arc<Vec<u8>>)>,
    bytes: usize,
}

impl MemoryCache {
    pub fn get(&mut self, blob: &BlobId) -> Option<Arc<Vec<u8>>> {
        let i = self.files.iter().position(|(b, _)| b == blob)?;
        let e = self.files.remove(i)?;
        let data = e.1.clone();
        self.files.push_back(e);
        Some(data)
    }

    pub fn put(&mut self, blob: BlobId, data: Arc<Vec<u8>>) {
        if self.get(&blob).is_some() || data.len() > MEMORY_CACHE / 2 {
            return;
        }
        self.bytes += data.len();
        self.files.push_back((blob, data));
        while self.bytes > MEMORY_CACHE {
            let Some((_, d)) = self.files.pop_front() else {
                break;
            };
            self.bytes -= d.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_cache_is_bounded_and_recent_first() {
        let mut c = MemoryCache::default();
        let big = Arc::new(vec![0u8; MEMORY_CACHE / 3]);
        c.put([1; 16], big.clone());
        c.put([2; 16], big.clone());
        assert!(c.get(&[1; 16]).is_some()); // 1 is now the most recent
        c.put([3; 16], big.clone());
        c.put([4; 16], big);
        // the least recently used went first
        assert!(c.get(&[2; 16]).is_none());
        assert!(c.get(&[1; 16]).is_some());
        assert!(c.get(&[3; 16]).is_some() && c.get(&[4; 16]).is_some());
        // too large to keep
        c.put([5; 16], Arc::new(vec![0u8; MEMORY_CACHE / 2 + 1]));
        assert!(c.get(&[5; 16]).is_none());
        assert!(c.bytes <= MEMORY_CACHE);
    }

    #[test]
    fn memory_cache_fills_to_the_byte_and_counts_what_it_evicts() {
        let mut c = MemoryCache::default();
        let half = Arc::new(vec![0u8; MEMORY_CACHE / 2]);
        c.put([1; 16], half.clone());
        c.put([2; 16], half.clone());
        assert_eq!(c.bytes, MEMORY_CACHE, "two halves fit exactly");
        assert!(c.get(&[1; 16]).is_some() && c.get(&[2; 16]).is_some());
        c.put([3; 16], Arc::new(vec![0u8; 10]));
        assert!(c.get(&[1; 16]).is_none(), "the oldest went");
        assert_eq!(c.bytes, MEMORY_CACHE / 2 + 10);
        // already there: neither counted twice nor reordered
        c.put([3; 16], Arc::new(vec![0u8; 10]));
        assert_eq!(c.bytes, MEMORY_CACHE / 2 + 10);
    }
}
