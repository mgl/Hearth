//! Server state: prekey bundles, one-time prekeys and offline queues.
//! Everything stored here is either public key material or E2E ciphertext.

use anyhow::Result;
use hearth_proto::{
    ErrorCode, IdentityKey, MAX_ONE_TIME_PREKEYS, OneTimePrekey, PrekeyBundle, ServerMsg,
    SignedPrekey,
};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::{HashMap, VecDeque};
use std::path::Path;

pub const MAX_QUEUE_MSGS: usize = 10_000;
pub const MAX_QUEUE_BYTES: usize = 64 * 1024 * 1024;
pub const QUEUE_TTL_MS: u64 = 30 * 24 * 3600 * 1000;
pub const BUNDLE_TTL_MS: u64 = 180 * 24 * 3600 * 1000;
pub const OTK_LOW_WATERMARK: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredBundle {
    pub identity_x: [u8; 32],
    #[serde(with = "BigArray")]
    pub identity_x_sig: [u8; 64],
    pub spk: SignedPrekey,
    pub last_seen: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Queued {
    pub id: u64,
    pub from: IdentityKey,
    pub ts: u64,
    pub payload: Vec<u8>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    queues: HashMap<IdentityKey, VecDeque<Queued>>,
    bundles: HashMap<IdentityKey, StoredBundle>,
    one_time: HashMap<IdentityKey, VecDeque<OneTimePrekey>>,
    next_id: u64,
    #[serde(skip)]
    queue_bytes: HashMap<IdentityKey, usize>,
    #[serde(skip)]
    dirty: bool,
}

impl Store {
    fn recompute(&mut self) {
        self.queue_bytes = self
            .queues
            .iter()
            .map(|(k, q)| (*k, q.iter().map(|m| m.payload.len()).sum()))
            .collect();
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn snapshot(&self) -> Vec<u8> {
        postcard::to_allocvec(self).unwrap_or_default()
    }

    pub fn touch(&mut self, who: &IdentityKey, now: u64) {
        if let Some(b) = self.bundles.get_mut(who) {
            b.last_seen = now;
        }
    }

    pub fn enqueue(
        &mut self,
        to: IdentityKey,
        from: IdentityKey,
        ts: u64,
        payload: Vec<u8>,
    ) -> Result<ServerMsg, ErrorCode> {
        let bytes = self.queue_bytes.entry(to).or_default();
        let q = self.queues.entry(to).or_default();
        if q.len() >= MAX_QUEUE_MSGS || *bytes + payload.len() > MAX_QUEUE_BYTES {
            return Err(ErrorCode::QueueFull);
        }
        self.next_id += 1;
        let id = self.next_id;
        *bytes += payload.len();
        let msg = ServerMsg::Deliver {
            id,
            from,
            ts,
            payload: payload.clone(),
        };
        q.push_back(Queued {
            id,
            from,
            ts,
            payload,
        });
        self.dirty = true;
        Ok(msg)
    }

    /// Messages waiting for offline recipients, all queues together.
    pub fn queued_total(&self) -> usize {
        self.queues.values().map(VecDeque::len).sum()
    }

    pub fn pending(&self, who: &IdentityKey) -> Vec<ServerMsg> {
        self.queues
            .get(who)
            .map(|q| {
                q.iter()
                    .map(|m| ServerMsg::Deliver {
                        id: m.id,
                        from: m.from,
                        ts: m.ts,
                        payload: m.payload.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn ack(&mut self, who: &IdentityKey, ids: &[u64]) {
        if let Some(q) = self.queues.get_mut(who) {
            let before = q.len();
            let mut freed = 0;
            q.retain(|m| {
                let keep = !ids.contains(&m.id);
                if !keep {
                    freed += m.payload.len();
                }
                keep
            });
            if q.len() != before {
                self.dirty = true;
                if let Some(b) = self.queue_bytes.get_mut(who) {
                    *b = b.saturating_sub(freed);
                }
            }
            if q.is_empty() {
                self.queues.remove(who);
                self.queue_bytes.remove(who);
            }
        }
    }

    pub fn publish_bundle(&mut self, who: IdentityKey, b: StoredBundle) {
        let rotated_identity_x = self
            .bundles
            .get(&who)
            .is_some_and(|old| old.identity_x != b.identity_x);
        if rotated_identity_x {
            self.one_time.remove(&who);
        }
        self.bundles.insert(who, b);
        self.dirty = true;
    }

    pub fn has_bundle(&self, who: &IdentityKey) -> bool {
        self.bundles.contains_key(who)
    }

    pub fn upload_one_time(&mut self, who: IdentityKey, keys: Vec<OneTimePrekey>) {
        let q = self.one_time.entry(who).or_default();
        for k in keys {
            if q.len() >= MAX_ONE_TIME_PREKEYS {
                break;
            }
            if !q.iter().any(|e| e.id == k.id) {
                q.push_back(k);
            }
        }
        self.dirty = true;
    }

    pub fn one_time_count(&self, who: &IdentityKey) -> usize {
        self.one_time.get(who).map_or(0, |q| q.len())
    }

    /// Returns the bundle (consuming one one-time prekey) and the remaining count.
    pub fn fetch_bundle(&mut self, target: &IdentityKey) -> (Option<PrekeyBundle>, usize) {
        let Some(b) = self.bundles.get(target) else {
            return (None, 0);
        };
        let otk = self.one_time.get_mut(target).and_then(|q| q.pop_front());
        if otk.is_some() {
            self.dirty = true;
        }
        let bundle = PrekeyBundle {
            identity: *target,
            identity_x: b.identity_x,
            identity_x_sig: b.identity_x_sig,
            signed_prekey: b.spk.clone(),
            one_time: otk,
        };
        (Some(bundle), self.one_time_count(target))
    }

    pub fn expire(&mut self, now: u64) {
        let mut changed = false;
        for q in self.queues.values_mut() {
            let before = q.len();
            q.retain(|m| now.saturating_sub(m.ts) < QUEUE_TTL_MS);
            changed |= q.len() != before;
        }
        self.queues.retain(|_, q| !q.is_empty());
        let stale: Vec<IdentityKey> = self
            .bundles
            .iter()
            .filter(|(_, b)| now.saturating_sub(b.last_seen) > BUNDLE_TTL_MS)
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            self.bundles.remove(&k);
            self.one_time.remove(&k);
            changed = true;
        }
        if changed {
            self.recompute();
            self.dirty = true;
        }
    }
}

pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Crash-safe write: temp file + fsync + atomic rename.
pub async fn save(dir: &Path, data: &[u8]) -> Result<()> {
    let dir = dir.to_path_buf();
    let data = data.to_vec();
    tokio::task::spawn_blocking(move || -> Result<()> {
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join("state.bin.tmp");
        write_private(&tmp, &data)?;
        std::fs::rename(&tmp, dir.join("state.bin"))?;
        Ok(())
    })
    .await??;
    Ok(())
}

pub async fn load(dir: &Path) -> Result<Store> {
    let path = dir.join("state.bin");
    if !path.exists() {
        return Ok(Store::default());
    }
    let bytes = tokio::fs::read(path).await?;
    let mut s: Store = postcard::from_bytes(&bytes)?;
    s.recompute();
    Ok(s)
}
