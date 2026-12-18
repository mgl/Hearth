//! Persistent client state, encrypted at rest with AES-256-GCM.
//!
//! The key comes from a passphrase (Argon2id, 64 MiB, t=3) or, by default, from
//! a random key file next to the state (protects against leaks of the state file
//! alone, e.g. through backups or sync tools). Writes are crash-safe
//! (temp file + fsync + atomic rename), and an exclusive lock prevents two
//! instances from using the same identity concurrently (which would fork the
//! ratchets).

use crate::api::{ConvId, MessageView, MsgId};
use crate::content::{DirectContent, GroupState};
use anyhow::{Context, Result, bail};
use hearth_crypto::identity::IdentitySecret;
use hearth_crypto::prims::{Aead, random};
use hearth_crypto::sender_key::{GroupId, GroupKeyStore, GroupMessage, OwnSenderKey};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const MAGIC: &[u8; 5] = b"HRTH\x01";
pub const HISTORY_PER_CONV: usize = 5000;
const SEEN_IDS: usize = 20_000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Contact {
    pub name: String,
    pub announced: Option<String>,
    pub accepted: bool,
    pub unread: u32,
    pub profile_sent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub state: GroupState,
    pub unread: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OwnGroupKey {
    pub key: OwnSenderKey,
    pub sent_to: BTreeSet<IdentityKey>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OutboxItem {
    pub req: u32,
    pub to: Vec<IdentityKey>,
    pub payload: Vec<u8>,
    pub msg: Option<(ConvId, MsgId)>,
    pub created: u64,
    pub ephemeral: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PendingPlain {
    pub content: DirectContent,
    pub created: u64,
    pub msg: Option<(ConvId, MsgId)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PendingGroup {
    pub from: IdentityKey,
    pub msg: GroupMessage,
    pub ts: u64,
}

#[derive(Serialize, Deserialize)]
pub struct State {
    pub identity: IdentitySecret,
    pub display_name: String,
    pub prekeys: PrekeyStore,
    pub sessions: SessionStore,
    pub group_keys: GroupKeyStore,
    pub own_keys: HashMap<GroupId, OwnGroupKey>,
    pub contacts: HashMap<IdentityKey, Contact>,
    pub groups: HashMap<GroupId, Group>,
    pub history: HashMap<ConvId, VecDeque<MessageView>>,
    pub outbox: VecDeque<OutboxItem>,
    pub pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pub pending_group: VecDeque<PendingGroup>,
    pub server_pins: HashMap<String, [u8; 32]>,
    pub seen: VecDeque<MsgId>,
    #[serde(skip)]
    pub seen_set: HashSet<MsgId>,
    pub next_req: u32,
}

impl State {
    pub fn new(identity: IdentitySecret, now: u64) -> Self {
        Self {
            identity,
            display_name: String::new(),
            prekeys: PrekeyStore::new(now),
            sessions: SessionStore::default(),
            group_keys: GroupKeyStore::default(),
            own_keys: HashMap::new(),
            contacts: HashMap::new(),
            groups: HashMap::new(),
            history: HashMap::new(),
            outbox: VecDeque::new(),
            pending_plain: HashMap::new(),
            pending_group: VecDeque::new(),
            server_pins: HashMap::new(),
            seen: VecDeque::new(),
            seen_set: HashSet::new(),
            next_req: 1,
        }
    }

    /// Returns false if the message id was already seen (dedup).
    pub fn mark_seen(&mut self, id: MsgId) -> bool {
        if !self.seen_set.insert(id) {
            return false;
        }
        self.seen.push_back(id);
        if self.seen.len() > SEEN_IDS {
            if let Some(old) = self.seen.pop_front() {
                self.seen_set.remove(&old);
            }
        }
        true
    }

    pub fn push_history(&mut self, m: MessageView) {
        let h = self.history.entry(m.conv).or_default();
        h.push_back(m);
        while h.len() > HISTORY_PER_CONV {
            h.pop_front();
        }
    }

    pub fn alloc_req(&mut self) -> u32 {
        let r = self.next_req;
        self.next_req = self.next_req.wrapping_add(1).max(1);
        r
    }
}

pub struct Storage {
    dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
    kdf: u8,
    salt: [u8; 16],
    _lock: File,
}

fn argon2_key(pass: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    let params =
        argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut k = Zeroizing::new([0u8; 32]);
    a.hash_password_into(pass.as_bytes(), salt, k.as_mut())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(k)
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

impl Storage {
    /// Open (or create) the data directory, take the instance lock and load the state.
    pub fn open(dir: &Path, passphrase: Option<&str>, now: u64) -> Result<(Storage, State)> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let lock = File::create(dir.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("another Hearth instance is already using {}", dir.display());
        }
        let path = dir.join("state.hearth");
        if path.exists() {
            let bytes = std::fs::read(&path)?;
            if bytes.len() < 5 + 1 + 16 + 12 + 16 || &bytes[..5] != MAGIC {
                bail!("state file corrupted");
            }
            let kdf = bytes[5];
            let salt: [u8; 16] = bytes[6..22].try_into().unwrap();
            let nonce: [u8; 12] = bytes[22..34].try_into().unwrap();
            let key = match (kdf, passphrase) {
                (1, Some(p)) => argon2_key(p, &salt)?,
                (1, None) => {
                    bail!("this profile is protected by a passphrase (set HEARTH_PASSPHRASE)")
                }
                (0, _) => {
                    let k = std::fs::read(dir.join("state.key"))
                        .context("missing key file state.key")?;
                    Zeroizing::new(k.as_slice().try_into().context("bad key file")?)
                }
                _ => bail!("unknown key derivation"),
            };
            let pt = Zeroizing::new(
                Aead::new(&key)
                    .open_to_vec(nonce, &bytes[..22], &bytes[34..])
                    .map_err(|_| anyhow::anyhow!("cannot decrypt state (wrong passphrase?)"))?,
            );
            let mut st: State = postcard::from_bytes(&pt).context("decode state")?;
            st.seen_set = st.seen.iter().copied().collect();
            Ok((
                Storage {
                    dir: dir.to_path_buf(),
                    key,
                    kdf,
                    salt,
                    _lock: lock,
                },
                st,
            ))
        } else {
            let salt = random::<16>();
            let (key, kdf) = match passphrase {
                Some(p) if !p.is_empty() => (argon2_key(p, &salt)?, 1),
                _ => {
                    let k = Zeroizing::new(random::<32>());
                    write_private(&dir.join("state.key"), k.as_ref())?;
                    (k, 0)
                }
            };
            let identity = hearth_crypto::Identity::generate().to_secret();
            let st = State::new(identity, now);
            let s = Storage {
                dir: dir.to_path_buf(),
                key,
                kdf,
                salt,
                _lock: lock,
            };
            s.save_blocking(&s.encrypt(&st)?)?;
            Ok((s, st))
        }
    }

    /// Serialise + encrypt (fast, on the caller's thread).
    pub fn encrypt(&self, st: &State) -> Result<Vec<u8>> {
        let pt = Zeroizing::new(postcard::to_allocvec(st)?);
        let nonce = random::<12>();
        let mut out = Vec::with_capacity(pt.len() + 64);
        out.extend_from_slice(MAGIC);
        out.push(self.kdf);
        out.extend_from_slice(&self.salt);
        let mut body = pt.to_vec();
        Aead::new(&self.key).seal(nonce, &out, &mut body);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn save_blocking(&self, data: &[u8]) -> Result<()> {
        let tmp = self.dir.join("state.hearth.tmp");
        write_private(&tmp, data)?;
        std::fs::rename(&tmp, self.dir.join("state.hearth"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persist_roundtrip_and_lock() {
        let dir = std::env::temp_dir().join(format!("hearth-store-{}", hex(&random::<8>())));
        let (s, mut st) = Storage::open(&dir, None, 0).unwrap();
        st.display_name = "alice".into();
        s.save_blocking(&s.encrypt(&st).unwrap()).unwrap();
        assert!(
            Storage::open(&dir, None, 0).is_err(),
            "second instance must be refused"
        );
        drop(s);
        let (_s, st2) = Storage::open(&dir, None, 0).unwrap();
        assert_eq!(st2.display_name, "alice");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn passphrase_protected() {
        let dir = std::env::temp_dir().join(format!("hearth-store-{}", hex(&random::<8>())));
        let (s, _) = Storage::open(&dir, Some("correct horse"), 0).unwrap();
        drop(s);
        assert!(Storage::open(&dir, Some("wrong"), 0).is_err());
        assert!(Storage::open(&dir, None, 0).is_err());
        assert!(Storage::open(&dir, Some("correct horse"), 0).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}
