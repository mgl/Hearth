//! Persistent client state, encrypted at rest with AES-256-GCM.
//!
//! The key comes from a passphrase (Argon2id, 64 MiB, t=3) or, by default, from
//! a random key stored apart from the state (protects against leaks of the state
//! file alone, e.g. through backups or sync tools). An exclusive lock prevents
//! two instances from using the same identity concurrently (which would fork the
//! ratchets).
//!
//! Desktop: files in the data directory, crash-safe writes (temp file + fsync +
//! atomic rename), OS file lock. Browser: IndexedDB (one transaction per
//! save), Web Locks API against a second tab.

use crate::api::{AttachmentView, ConvId, DeviceChoice, MessageView, MsgId, VoiceSettings};
use crate::content::{DirectContent, FileRef, GroupState};
use anyhow::{Context, Result, bail};
use hearth_crypto::identity::IdentitySecret;
use hearth_crypto::prims::{Aead, random};
use hearth_crypto::seal::GroupSeal;
use hearth_crypto::sender_key::{GroupId, GroupKeyStore, GroupMessage, OwnSenderKey};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use zeroize::Zeroizing;

const MAGIC: &[u8; 5] = b"HRTH\x02";
pub const HISTORY_PER_CONV: usize = 5000;
const SEEN_IDS: usize = 20_000;
/// Envelopes no group could open yet, kept until the invite arrives: at most
/// this many, and this many bytes.
pub const PENDING_SEALED_MAX: usize = 256;
pub const PENDING_SEALED_BYTES: usize = 4 << 20;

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
    /// The secrets the group had before its last changes, newest first: they
    /// still open envelopes sealed by members who had not heard of a change.
    pub old_secrets: Vec<[u8; 32]>,
}

/// Secrets of a group kept after it changes ([`Group::old_secrets`]).
pub const OLD_SECRETS: usize = 2;

impl Group {
    pub fn new(state: GroupState) -> Self {
        Self {
            state,
            unread: 0,
            old_secrets: Vec::new(),
        }
    }

    /// Whether `state`, sent by `from`, may replace this group's: only from
    /// the administrator, and only newer (no rollback).
    pub fn accepts(&self, from: &IdentityKey, state: &GroupState) -> bool {
        self.state.admin == *from && state.version > self.state.version
    }

    /// Take `state`, keeping the secret it replaces, if any, to open late
    /// envelopes.
    pub fn update(&mut self, state: GroupState) {
        if state.secret != self.state.secret {
            self.old_secrets.insert(0, self.state.secret);
            self.old_secrets.truncate(OLD_SECRETS);
        }
        self.state = state;
    }

    /// Draw a new secret (the admin, when a member leaves): the members who
    /// remain get it, the one who left does not.
    pub fn rotate_secret(&mut self) {
        let mut state = self.state.clone();
        state.secret = random();
        self.update(state);
    }

    fn secrets(&self) -> impl Iterator<Item = &[u8; 32]> {
        std::iter::once(&self.state.secret).chain(&self.old_secrets)
    }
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
    pub msg: GroupMessage,
    pub ts: u64,
}

/// A sealed envelope that none of our groups could open when it arrived.
#[derive(Clone, Serialize, Deserialize)]
pub struct PendingSealed {
    pub ts: u64,
    pub payload: Vec<u8>,
}

/// The relay a profile uses, and the certificate hashes it accepts from it:
/// given with the address, or else learned on first use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    pub addr: String,
    pub pins: Vec<[u8; 32]>,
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
    /// Attachments are stored apart, in an extension record.
    #[serde(with = "history_format")]
    pub history: HashMap<ConvId, VecDeque<MessageView>>,
    pub outbox: VecDeque<OutboxItem>,
    pub pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pub pending_group: VecDeque<PendingGroup>,
    pub pending_sealed: VecDeque<PendingSealed>,
    pub relay: Option<Relay>,
    pub seen: VecDeque<MsgId>,
    #[serde(skip)]
    pub seen_set: HashSet<MsgId>,
    pub next_req: u32,
    /// Stored after the state as an extension record (see [`Extensions`]).
    #[serde(skip)]
    pub voice: VoiceSettings,
    /// Extension record too.
    #[serde(skip)]
    pub devices: DeviceChoice,
    /// How to fetch the file of a message (extension record, with the
    /// attachments of the history).
    #[serde(skip)]
    pub files: HashMap<MsgId, FileRef>,
}

/// The history as it was stored before attachments: a message without its
/// `attachment`, which goes to the [`EXT_ATTACHMENTS`] record.
mod history_format {
    use super::*;
    use crate::api::MessageStatus;
    use hearth_proto::IdentityKey;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize)]
    struct Ref<'a> {
        id: &'a MsgId,
        conv: &'a ConvId,
        channel: &'a Option<String>,
        from: &'a IdentityKey,
        body: &'a str,
        ts: u64,
        outgoing: bool,
        status: MessageStatus,
    }

    #[derive(Deserialize)]
    struct Owned {
        id: MsgId,
        conv: ConvId,
        channel: Option<String>,
        from: IdentityKey,
        body: String,
        ts: u64,
        outgoing: bool,
        status: MessageStatus,
    }

    struct Conv<'a>(&'a VecDeque<MessageView>);

    impl Serialize for Conv<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(self.0.iter().map(|m| Ref {
                id: &m.id,
                conv: &m.conv,
                channel: &m.channel,
                from: &m.from,
                body: &m.body,
                ts: m.ts,
                outgoing: m.outgoing,
                status: m.status,
            }))
        }
    }

    pub fn serialize<S: Serializer>(
        h: &HashMap<ConvId, VecDeque<MessageView>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_map(h.iter().map(|(c, v)| (c, Conv(v))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<HashMap<ConvId, VecDeque<MessageView>>, D::Error> {
        let h = HashMap::<ConvId, VecDeque<Owned>>::deserialize(d)?;
        Ok(h.into_iter()
            .map(|(c, v)| {
                let v = v
                    .into_iter()
                    .map(|m| MessageView {
                        id: m.id,
                        conv: m.conv,
                        channel: m.channel,
                        from: m.from,
                        body: m.body,
                        ts: m.ts,
                        outgoing: m.outgoing,
                        status: m.status,
                        attachment: None,
                    })
                    .collect();
                (c, v)
            })
            .collect())
    }
}

/// Settings added after the state format was fixed. postcard is not
/// self-describing, so a new field in [`State`] would make older profiles
/// unreadable; instead each setting is a tagged record after the state.
/// Unknown tags are skipped and missing ones take their default, so profiles
/// load in both directions across versions.
#[derive(Serialize, Deserialize, Default)]
struct Extensions(Vec<(u16, Vec<u8>)>);

const EXT_VOICE: u16 = 1;
const EXT_DEVICES: u16 = 2;
/// The attachments of the history, with their file keys once uploaded.
const EXT_ATTACHMENTS: u16 = 3;

type Attachments = Vec<(MsgId, AttachmentView, Option<FileRef>)>;

impl Extensions {
    fn of(st: &State) -> Result<Self> {
        let attachments: Attachments = st
            .history
            .values()
            .flatten()
            .filter_map(|m| {
                let a = m.attachment.clone()?;
                Some((m.id, a, st.files.get(&m.id).cloned()))
            })
            .collect();
        Ok(Self(vec![
            (EXT_VOICE, postcard::to_allocvec(&st.voice)?),
            (EXT_DEVICES, postcard::to_allocvec(&st.devices)?),
            (EXT_ATTACHMENTS, postcard::to_allocvec(&attachments)?),
        ]))
    }
    fn apply(self, st: &mut State) {
        // records from newer versions are skipped
        for (tag, data) in self.0 {
            match tag {
                EXT_VOICE => {
                    if let Ok(v) = postcard::from_bytes(&data) {
                        st.voice = v;
                    }
                }
                EXT_DEVICES => {
                    if let Ok(d) = postcard::from_bytes(&data) {
                        st.devices = d;
                    }
                }
                EXT_ATTACHMENTS => {
                    if let Ok(a) = postcard::from_bytes::<Attachments>(&data) {
                        let mut a: HashMap<MsgId, (AttachmentView, Option<FileRef>)> =
                            a.into_iter().map(|(id, v, f)| (id, (v, f))).collect();
                        for m in st.history.values_mut().flatten() {
                            if let Some((v, f)) = a.remove(&m.id) {
                                m.attachment = Some(v);
                                if let Some(f) = f {
                                    st.files.insert(m.id, f);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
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
            pending_sealed: VecDeque::new(),
            relay: None,
            seen: VecDeque::new(),
            seen_set: HashSet::new(),
            next_req: 1,
            voice: VoiceSettings::default(),
            devices: DeviceChoice::default(),
            files: HashMap::new(),
        }
    }

    /// Keep an envelope that none of our groups opened, dropping the oldest
    /// past [`PENDING_SEALED_MAX`] envelopes or [`PENDING_SEALED_BYTES`].
    pub fn keep_sealed(&mut self, p: PendingSealed) {
        let q = &mut self.pending_sealed;
        q.push_back(p);
        let mut bytes: usize = q.iter().map(|p| p.payload.len()).sum();
        while q.len() > PENDING_SEALED_MAX || bytes > PENDING_SEALED_BYTES {
            let Some(old) = q.pop_front() else { break };
            bytes -= old.payload.len();
        }
    }

    /// The message inside a group envelope, if one of our groups sealed it
    /// (found by its hint) and it is a message of that group.
    pub fn open_group(&self, payload: &[u8]) -> Option<GroupMessage> {
        self.groups.iter().find_map(|(g, gr)| {
            let seal = gr
                .secrets()
                .map(GroupSeal::new)
                .find(|seal| seal.matches(payload))?;
            let inner = seal.open(payload).ok()?;
            postcard::from_bytes::<GroupMessage>(&inner)
                .ok()
                .filter(|gm| gm.group == *g)
        })
    }

    /// The kept envelopes that a group of ours now opens, in the order they
    /// arrived, with their relay time. The others stay.
    pub fn take_openable(&mut self) -> Vec<(u64, GroupMessage)> {
        let mut opened = Vec::new();
        for p in std::mem::take(&mut self.pending_sealed) {
            match self.open_group(&p.payload) {
                Some(gm) => opened.push((p.ts, gm)),
                None => self.pending_sealed.push_back(p),
            }
        }
        opened
    }

    /// Returns false if the message id was already seen (dedup).
    pub fn mark_seen(&mut self, id: MsgId) -> bool {
        if !self.seen_set.insert(id) {
            return false;
        }
        self.seen.push_back(id);
        if self.seen.len() > SEEN_IDS
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_set.remove(&old);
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

    /// Use the relay at `addr`: `host:port`, optionally followed by
    /// `#<sha256 hex>[,<sha256 hex>...]` to pin its certificate. The same
    /// relay keeps the pins learned on first use unless new ones are given.
    pub fn use_relay(&mut self, addr: &str) -> anyhow::Result<&Relay> {
        let (addr, pins) = crate::net::parse_server(addr)?;
        match &mut self.relay {
            Some(r) if r.addr == addr && pins.is_empty() => {}
            r => *r = Some(Relay { addr, pins }),
        }
        Ok(self.relay.as_ref().expect("just set"))
    }

    /// A request id. They stay below 2^31: transfers use the upper half.
    pub fn alloc_req(&mut self) -> u32 {
        let r = self.next_req.clamp(1, 0x7fff_ffff);
        self.next_req = if r == 0x7fff_ffff { 1 } else { r + 1 };
        r
    }
}

/// Encryption parameters of a profile.
pub struct Sealer {
    key: Zeroizing<[u8; 32]>,
    kdf: u8,
    salt: [u8; 16],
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

impl Sealer {
    /// New profile: returns the sealer and, without passphrase, the random key
    /// to store apart from the state.
    fn create(passphrase: Option<&str>) -> Result<(Self, Option<Zeroizing<[u8; 32]>>)> {
        let salt = random::<16>();
        Ok(match passphrase {
            Some(p) if !p.is_empty() => (
                Self {
                    key: argon2_key(p, &salt)?,
                    kdf: 1,
                    salt,
                },
                None,
            ),
            _ => {
                let k = Zeroizing::new(random::<32>());
                (
                    Self {
                        key: k.clone(),
                        kdf: 0,
                        salt,
                    },
                    Some(k),
                )
            }
        })
    }

    /// Existing profile: derive or load the key and decrypt the state.
    fn open(
        bytes: &[u8],
        passphrase: Option<&str>,
        key_file: Option<Vec<u8>>,
    ) -> Result<(Self, State)> {
        if bytes.len() < 5 + 1 + 16 + 12 + 16 || &bytes[..5] != MAGIC {
            bail!("state file corrupted");
        }
        let kdf = bytes[5];
        let salt: [u8; 16] = bytes[6..22].try_into().unwrap();
        let nonce: [u8; 12] = bytes[22..34].try_into().unwrap();
        let key = match (kdf, passphrase) {
            (1, Some(p)) => argon2_key(p, &salt)?,
            (1, None) => bail!("this profile is protected by a passphrase (set HEARTH_PASSPHRASE)"),
            (0, _) => {
                let k = key_file.context("missing state key")?;
                Zeroizing::new(k.as_slice().try_into().context("bad state key")?)
            }
            _ => bail!("unknown key derivation"),
        };
        let pt = Zeroizing::new(
            Aead::new(&key)
                .open_to_vec(nonce, &bytes[..22], &bytes[34..])
                .map_err(|_| anyhow::anyhow!("cannot decrypt state (wrong passphrase?)"))?,
        );
        let (mut st, rest): (State, _) = postcard::take_from_bytes(&pt).context("decode state")?;
        if !rest.is_empty() {
            postcard::from_bytes::<Extensions>(rest)
                .context("decode state extensions")?
                .apply(&mut st);
        }
        st.seen_set = st.seen.iter().copied().collect();
        Ok((Self { key, kdf, salt }, st))
    }

    /// Serialise + encrypt (fast, on the caller's thread).
    pub fn encrypt(&self, st: &State) -> Result<Vec<u8>> {
        let mut pt = Zeroizing::new(postcard::to_allocvec(st)?);
        pt.extend_from_slice(&postcard::to_allocvec(&Extensions::of(st)?)?);
        Ok(self.seal(&pt))
    }

    fn seal(&self, pt: &[u8]) -> Vec<u8> {
        let nonce = random::<12>();
        let mut out = Vec::with_capacity(pt.len() + 64);
        out.extend_from_slice(MAGIC);
        out.push(self.kdf);
        out.extend_from_slice(&self.salt);
        let mut body = pt.to_vec();
        Aead::new(&self.key).seal(nonce, &out, &mut body);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        out
    }
}

/// Outcome of [`Storage::persist`].
pub enum Persist {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Done(Result<()>),
    /// Asynchronous write; completion arrives as `Internal::Saved`.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Pending,
}

#[cfg(not(target_arch = "wasm32"))]
pub use fs::Storage;
#[cfg(target_arch = "wasm32")]
pub use idb_store::Storage;

#[cfg(not(target_arch = "wasm32"))]
mod fs {
    use super::*;
    use std::fs::File;
    use std::path::{Path, PathBuf};

    pub struct Storage {
        dir: PathBuf,
        pub sealer: Sealer,
        _lock: File,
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
                let (sealer, st) = Sealer::open(
                    &bytes,
                    passphrase,
                    std::fs::read(dir.join("state.key")).ok(),
                )?;
                Ok((
                    Storage {
                        dir: dir.to_path_buf(),
                        sealer,
                        _lock: lock,
                    },
                    st,
                ))
            } else {
                let (sealer, key_file) = Sealer::create(passphrase)?;
                if let Some(k) = key_file {
                    write_private(&dir.join("state.key"), k.as_ref())?;
                }
                let st = State::new(hearth_crypto::Identity::generate().to_secret(), now);
                let s = Storage {
                    dir: dir.to_path_buf(),
                    sealer,
                    _lock: lock,
                };
                s.save_blocking(&s.sealer.encrypt(&st)?)?;
                Ok((s, st))
            }
        }

        /// Where files sent and received are cached (sealed).
        pub fn files_dir(&self) -> Option<PathBuf> {
            Some(self.dir.join("files"))
        }

        pub fn save_blocking(&self, data: &[u8]) -> Result<()> {
            let tmp = self.dir.join("state.hearth.tmp");
            write_private(&tmp, data)?;
            std::fs::rename(&tmp, self.dir.join("state.hearth"))?;
            Ok(())
        }

        /// Write the encrypted state (synchronously, off the async workers' budget).
        pub fn persist(
            &self,
            data: Vec<u8>,
            _notify: &tokio::sync::mpsc::UnboundedSender<crate::engine::Internal>,
        ) -> Persist {
            Persist::Done(tokio::task::block_in_place(|| self.save_blocking(&data)))
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod idb_store {
    use super::*;
    use crate::engine::Internal;
    use js_sys::{Promise, Uint8Array};
    use std::rc::Rc;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{IdbDatabase, IdbOpenDbRequest, IdbRequest, IdbTransaction, IdbTransactionMode};

    type Database = IdbDatabase;

    const DB: &str = "hearth";
    const STORE: &str = "profiles";

    pub struct Storage {
        db: Rc<Database>,
        profile: String,
        pub sealer: Sealer,
    }

    fn js_err(e: impl std::fmt::Debug) -> anyhow::Error {
        anyhow::anyhow!("IndexedDB: {e:?}")
    }

    /// Resolve when `target` fires `ok`, reject on `error`/`abort`.
    async fn event(target: &web_sys::EventTarget, ok: &str) -> Result<()> {
        let target = target.clone();
        let ok = ok.to_string();
        let p = Promise::new(&mut |resolve, reject| {
            let on_ok = Closure::once_into_js(move |_: JsValue| {
                let _ = resolve.call0(&JsValue::NULL);
            });
            let r2 = reject.clone();
            let on_err = Closure::once_into_js(move |e: JsValue| {
                let _ = reject.call1(&JsValue::NULL, &e);
            });
            let on_abort = Closure::once_into_js(move |e: JsValue| {
                let _ = r2.call1(&JsValue::NULL, &e);
            });
            let _ = target.add_event_listener_with_callback(&ok, on_ok.unchecked_ref());
            let _ = target.add_event_listener_with_callback("error", on_err.unchecked_ref());
            let _ = target.add_event_listener_with_callback("abort", on_abort.unchecked_ref());
        });
        JsFuture::from(p).await.map_err(js_err)?;
        Ok(())
    }

    /// A property of the global scope: the page's `window` or, for the
    /// client worker, its `self`.
    fn global(name: &str) -> Result<JsValue> {
        let v =
            js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str(name)).map_err(js_err)?;
        if v.is_undefined() {
            bail!("{name} unavailable");
        }
        Ok(v)
    }

    async fn open_db() -> Result<Database> {
        let factory: web_sys::IdbFactory = global("indexedDB")?.dyn_into().map_err(js_err)?;
        let req: IdbOpenDbRequest = factory.open_with_u32(DB, 1).map_err(js_err)?;
        let upgrade = Closure::<dyn FnMut(JsValue)>::new({
            let req = req.clone();
            move |_| {
                if let Ok(db) = req.result().and_then(|r| r.dyn_into::<IdbDatabase>())
                    && !db.object_store_names().contains(STORE)
                {
                    let _ = db.create_object_store(STORE);
                }
            }
        });
        req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
        event(&req, "success").await?;
        drop(upgrade);
        req.result().map_err(js_err)?.dyn_into().map_err(js_err)
    }

    async fn get(db: &Database, key: &str) -> Result<Option<Vec<u8>>> {
        let tx = db.transaction_with_str(STORE).map_err(js_err)?;
        let req: IdbRequest = tx
            .object_store(STORE)
            .map_err(js_err)?
            .get(&JsValue::from_str(key))
            .map_err(js_err)?;
        event(&req, "success").await?;
        let v = req.result().map_err(js_err)?;
        Ok(v.dyn_into::<Uint8Array>().ok().map(|a| a.to_vec()))
    }

    /// Write all items in one transaction; resolves once it is durable.
    async fn put(db: &Database, items: &[(&str, &[u8])]) -> Result<()> {
        let tx: IdbTransaction = db
            .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
            .map_err(js_err)?;
        let store = tx.object_store(STORE).map_err(js_err)?;
        for (k, v) in items {
            store
                .put_with_key(&Uint8Array::from(*v), &JsValue::from_str(k))
                .map_err(js_err)?;
        }
        event(&tx, "complete").await
    }

    /// Hold an exclusive Web Lock for the profile for the lifetime of the
    /// page (or of the worker that runs the client).
    async fn lock(profile: &str) -> Result<()> {
        let locks = js_sys::Reflect::get(&global("navigator")?, &JsValue::from_str("locks"))
            .map_err(js_err)?;
        let opts = js_sys::Object::new();
        js_sys::Reflect::set(&opts, &JsValue::from_str("ifAvailable"), &JsValue::TRUE)
            .map_err(js_err)?;
        let (tx, rx) = futures_channel::oneshot::channel::<bool>();
        let tx = std::cell::RefCell::new(Some(tx));
        let cb =
            wasm_bindgen::closure::Closure::once_into_js(move |lock: JsValue| -> js_sys::Promise {
                let got = !lock.is_null();
                if let Some(tx) = tx.borrow_mut().take() {
                    let _ = tx.send(got);
                }
                // never resolves: the lock is held until the page goes away
                js_sys::Promise::new(&mut |_, _| {})
            });
        // called untyped: the typed binding of this unstable API keeps changing
        let request: js_sys::Function = js_sys::Reflect::get(&locks, &JsValue::from_str("request"))
            .map_err(js_err)?
            .dyn_into()
            .map_err(js_err)?;
        request
            .call3(
                &locks,
                &JsValue::from_str(&format!("hearth:{profile}")),
                &opts,
                &cb,
            )
            .map_err(js_err)?;
        if !rx.await.unwrap_or(false) {
            bail!("this profile is already open in another tab");
        }
        Ok(())
    }

    impl Storage {
        pub async fn open(
            profile: &str,
            passphrase: Option<&str>,
            now: u64,
        ) -> Result<(Storage, State)> {
            lock(profile).await?;
            tracing::debug!("storage: profile lock acquired");
            let db = open_db().await?;
            tracing::debug!("storage: database open");
            let (k_state, k_key) = (format!("{profile}/state"), format!("{profile}/key"));
            if let Some(bytes) = get(&db, &k_state).await? {
                let key_file = get(&db, &k_key).await?;
                let (sealer, st) = Sealer::open(&bytes, passphrase, key_file)?;
                Ok((
                    Storage {
                        db: Rc::new(db),
                        profile: profile.to_string(),
                        sealer,
                    },
                    st,
                ))
            } else {
                let (sealer, key_file) = Sealer::create(passphrase)?;
                let st = State::new(hearth_crypto::Identity::generate().to_secret(), now);
                let bytes = sealer.encrypt(&st)?;
                tracing::debug!("storage: new profile created, saving");
                match &key_file {
                    Some(k) => put(&db, &[(&k_key, k.as_ref()), (&k_state, &bytes)]).await?,
                    None => put(&db, &[(&k_state, &bytes)]).await?,
                }
                Ok((
                    Storage {
                        db: Rc::new(db),
                        profile: profile.to_string(),
                        sealer,
                    },
                    st,
                ))
            }
        }

        /// No file cache in the browser.
        pub fn files_dir(&self) -> Option<std::path::PathBuf> {
            None
        }

        /// Start an asynchronous write; completion is reported as `Internal::Saved`.
        pub fn persist(
            &self,
            data: Vec<u8>,
            notify: &tokio::sync::mpsc::UnboundedSender<Internal>,
        ) -> Persist {
            let (db, key, notify) = (
                self.db.clone(),
                format!("{}/state", self.profile),
                notify.clone(),
            );
            crate::rt::spawn(async move {
                let r = put(&db, &[(&key, &data)])
                    .await
                    .map_err(|e| format!("{e:#}"));
                let _ = notify.send(Internal::Saved(r));
            });
            Persist::Pending
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn group(st: &mut State, name: &str) -> (GroupId, [u8; 32]) {
        let (id, secret) = (random::<16>(), random::<32>());
        join(st, name, id, secret);
        (id, secret)
    }

    fn join(st: &mut State, name: &str, id: GroupId, secret: [u8; 32]) {
        let state = GroupState {
            id,
            name: name.into(),
            admin: [1; 32],
            members: vec![[1; 32], [2; 32]],
            channels: vec!["general".into()],
            secret,
            version: 1,
        };
        st.groups.insert(id, Group::new(state));
    }

    fn group_envelope(g: GroupId, secret: &[u8; 32], body: &[u8]) -> (GroupMessage, Vec<u8>) {
        let gm = OwnSenderKey::generate().encrypt(g, [2; 32], body);
        let sealed = GroupSeal::new(secret).seal(&postcard::to_allocvec(&gm).unwrap());
        (gm, sealed)
    }

    #[test]
    fn group_envelopes_open_with_their_own_group_only() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        assert_eq!(st.open_group(&random::<100>()), None);
        let (a, a_secret) = group(&mut st, "a");
        let (b, b_secret) = group(&mut st, "b");
        let (gm, sealed) = group_envelope(a, &a_secret, b"to a");
        assert_eq!(st.open_group(&sealed), Some(gm));
        let (gm, sealed) = group_envelope(b, &b_secret, b"to b");
        assert_eq!(st.open_group(&sealed), Some(gm));
        // a message of group b sealed under a's key is not a's
        let (_, sealed) = group_envelope(b, &a_secret, b"mislabelled");
        assert_eq!(st.open_group(&sealed), None);
        // not a group message
        let not_gm = GroupSeal::new(&a_secret).seal(b"x");
        assert_eq!(st.open_group(&not_gm), None);
        // a group we are not in
        let (_, sealed) = group_envelope(random::<16>(), &random::<32>(), b"other");
        assert_eq!(st.open_group(&sealed), None);
        // the hint matches but the content was changed
        let (_, mut sealed) = group_envelope(a, &a_secret, b"to a");
        *sealed.last_mut().unwrap() ^= 1;
        assert_eq!(st.open_group(&sealed), None);
    }

    #[test]
    fn only_newer_states_from_the_admin_are_taken() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let (g, _) = group(&mut st, "g");
        let gr = &st.groups[&g];
        let admin = gr.state.admin;
        let member = gr.state.members[1];
        let next = |version, admin| GroupState {
            version,
            admin,
            ..gr.state.clone()
        };
        assert!(gr.accepts(&admin, &next(2, admin)));
        assert!(!gr.accepts(&admin, &next(1, admin)), "same version");
        assert!(!gr.accepts(&admin, &next(0, admin)), "rollback");
        assert!(
            !gr.accepts(&member, &next(2, member)),
            "a member naming itself admin"
        );
        assert!(!gr.accepts(&member, &next(1, member)));
    }

    #[test]
    fn late_envelopes_open_with_the_secrets_a_group_had() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let (g, first) = group(&mut st, "g");
        let late = |secret: &[u8; 32]| group_envelope(g, secret, b"late");
        let gr = st.groups.get_mut(&g).unwrap();
        // a change that keeps the secret keeps no old one
        let mut renamed = gr.state.clone();
        renamed.name = "renamed".into();
        gr.update(renamed);
        assert!(gr.old_secrets.is_empty());
        gr.rotate_secret();
        let second = gr.state.secret;
        assert_ne!(second, first);
        assert_eq!(gr.state.name, "renamed");
        gr.rotate_secret();
        let third = gr.state.secret;
        assert_eq!(gr.old_secrets, [second, first]);
        gr.rotate_secret();
        assert_eq!(gr.old_secrets, [third, second]);
        for secret in [third, second, st.groups[&g].state.secret] {
            let (gm, sealed) = late(&secret);
            assert_eq!(st.open_group(&sealed), Some(gm));
        }
        // older than the secrets kept
        assert_eq!(st.open_group(&late(&first).1), None);
    }

    #[test]
    fn kept_envelopes_open_once_their_group_is_known() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let id = random::<16>();
        let secret = random::<32>();
        let (first, e1) = group_envelope(id, &secret, b"early");
        let (second, e2) = group_envelope(id, &secret, b"early too");
        st.keep_sealed(PendingSealed { ts: 1, payload: e1 });
        st.keep_sealed(PendingSealed {
            ts: 2,
            payload: vec![7; 50],
        });
        st.keep_sealed(PendingSealed { ts: 3, payload: e2 });
        assert!(st.take_openable().is_empty());
        assert_eq!(st.pending_sealed.len(), 3);

        // the invite arrives
        join(&mut st, "late", id, secret);
        assert_eq!(st.take_openable(), [(1, first), (3, second)]);
        let left: Vec<u64> = st.pending_sealed.iter().map(|p| p.ts).collect();
        assert_eq!(left, [2]);
    }

    #[test]
    fn unopened_envelopes_are_bounded_oldest_first() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let sealed = |ts, len| PendingSealed {
            ts,
            payload: vec![0; len],
        };
        for ts in 0..PENDING_SEALED_MAX as u64 + 3 {
            st.keep_sealed(sealed(ts, 10));
        }
        assert_eq!(st.pending_sealed.len(), PENDING_SEALED_MAX);
        assert_eq!(st.pending_sealed.front().unwrap().ts, 3);

        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let big = PENDING_SEALED_BYTES / 4;
        for ts in 0..4 {
            st.keep_sealed(sealed(ts, big));
        }
        assert_eq!(st.pending_sealed.len(), 4, "exactly the limit is kept");
        st.keep_sealed(sealed(4, 1));
        let left: Vec<u64> = st.pending_sealed.iter().map(|p| p.ts).collect();
        assert_eq!(left, [1, 2, 3, 4]);
        // one envelope over the limit on its own is not kept
        st.keep_sealed(sealed(5, PENDING_SEALED_BYTES + 1));
        assert!(st.pending_sealed.is_empty());
    }

    #[test]
    fn persist_roundtrip_and_lock() {
        let dir = std::env::temp_dir().join(format!("hearth-store-{}", hex(&random::<8>())));
        let (s, mut st) = Storage::open(&dir, None, 0).unwrap();
        st.display_name = "alice".into();
        s.save_blocking(&s.sealer.encrypt(&st).unwrap()).unwrap();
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

    #[test]
    fn a_relay_keeps_its_pins_unless_given_new_ones() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        assert!(st.use_relay("").is_err());
        let pin = "01".repeat(32);
        assert_eq!(st.use_relay(&format!("a:1#{pin}")).unwrap().pins, [[1; 32]]);
        assert_eq!(st.use_relay(" a:1 ").unwrap().pins, [[1; 32]]);
        let r = st.use_relay(&format!("a:1#{}", "02".repeat(32))).unwrap();
        assert_eq!(r.pins, [[2; 32]]);
        let r = st.use_relay("b:2").unwrap();
        assert_eq!((r.addr.as_str(), r.pins.len()), ("b:2", 0));
    }

    #[test]
    fn settings_extensions_are_backward_and_forward_compatible() {
        let (sealer, key) = Sealer::create(None).unwrap();
        let key = key.unwrap().to_vec();
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        st.display_name = "alice".into();

        // a profile saved before extensions existed: defaults apply
        let old = sealer.seal(&postcard::to_allocvec(&st).unwrap());
        let (_, loaded) = Sealer::open(&old, None, Some(key.clone())).unwrap();
        assert_eq!(loaded.display_name, "alice");
        assert_eq!(loaded.voice, VoiceSettings::default());

        // round trip
        st.voice = VoiceSettings {
            echo_cancellation: false,
            noise_suppression: true,
            auto_gain: false,
        };
        st.devices.input = Some(crate::api::AudioDevice {
            id: "alsa:hw:1,0".into(),
            name: "USB Microphone".into(),
        });
        let (_, loaded) =
            Sealer::open(&sealer.encrypt(&st).unwrap(), None, Some(key.clone())).unwrap();
        assert_eq!(loaded.voice, st.voice);
        assert_eq!(loaded.devices, st.devices);

        // an older version that only knew the voice record
        let mut pt = postcard::to_allocvec(&st).unwrap();
        let mut ext = Extensions::of(&st).unwrap();
        ext.0.retain(|(t, _)| *t == EXT_VOICE);
        pt.extend_from_slice(&postcard::to_allocvec(&ext).unwrap());
        let (_, loaded) = Sealer::open(&sealer.seal(&pt), None, Some(key.clone())).unwrap();
        assert_eq!(loaded.voice, st.voice);
        assert_eq!(loaded.devices, DeviceChoice::default());

        // a newer version's unknown record is skipped
        let mut pt = postcard::to_allocvec(&st).unwrap();
        let mut ext = Extensions::of(&st).unwrap();
        ext.0.insert(0, (999, vec![1, 2, 3]));
        pt.extend_from_slice(&postcard::to_allocvec(&ext).unwrap());
        let (_, loaded) = Sealer::open(&sealer.seal(&pt), None, Some(key)).unwrap();
        assert_eq!(loaded.voice, st.voice);
        assert_eq!(loaded.devices, st.devices);
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn message(id: u8, attachment: Option<AttachmentView>) -> MessageView {
        MessageView {
            id: [id; 16],
            conv: ConvId::Direct([9; 32]),
            channel: None,
            from: [9; 32],
            body: format!("m{id}"),
            ts: 1000 + u64::from(id),
            outgoing: id.is_multiple_of(2),
            status: crate::api::MessageStatus::Sent,
            attachment,
        }
    }

    #[test]
    fn history_keeps_the_format_of_older_versions() {
        // MessageView as it was before attachments
        #[derive(Serialize)]
        struct Old {
            id: MsgId,
            conv: ConvId,
            channel: Option<String>,
            from: IdentityKey,
            body: String,
            ts: u64,
            outgoing: bool,
            status: crate::api::MessageStatus,
        }
        #[derive(Serialize)]
        struct H<'a>(#[serde(with = "history_format")] &'a HashMap<ConvId, VecDeque<MessageView>>);
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        st.push_history(message(1, None));
        st.push_history(message(2, None));
        let old: HashMap<ConvId, VecDeque<Old>> = st
            .history
            .iter()
            .map(|(c, v)| {
                let v = v
                    .iter()
                    .map(|m| Old {
                        id: m.id,
                        conv: m.conv,
                        channel: m.channel.clone(),
                        from: m.from,
                        body: m.body.clone(),
                        ts: m.ts,
                        outgoing: m.outgoing,
                        status: m.status,
                    })
                    .collect();
                (*c, v)
            })
            .collect();
        assert_eq!(
            postcard::to_allocvec(&H(&st.history)).unwrap(),
            postcard::to_allocvec(&old).unwrap()
        );
    }

    #[test]
    fn attachments_survive_a_save() {
        let (sealer, key) = Sealer::create(None).unwrap();
        let key = key.unwrap().to_vec();
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let a = AttachmentView {
            name: "cat.png".into(),
            mime: "image/png".into(),
            size: 1234,
            dims: Some((640, 480)),
        };
        let f = FileRef {
            blob: [3; 16],
            key: [4; 32],
            size: 1234,
            name: a.name.clone(),
            mime: a.mime.clone(),
            dims: a.dims,
        };
        st.push_history(message(1, Some(a.clone()))); // uploaded
        st.push_history(message(2, Some(a.clone()))); // upload never finished
        st.push_history(message(3, None));
        st.files.insert([1; 16], f.clone());
        st.files.insert([7; 16], f.clone()); // no longer in the history
        let (_, loaded) =
            Sealer::open(&sealer.encrypt(&st).unwrap(), None, Some(key.clone())).unwrap();
        let h = &loaded.history[&ConvId::Direct([9; 32])];
        assert_eq!(h[0].attachment.as_ref(), Some(&a));
        assert_eq!(h[1].attachment.as_ref(), Some(&a));
        assert_eq!(h[2].attachment, None);
        assert_eq!(loaded.files.len(), 1);
        assert_eq!(loaded.files[&[1; 16]], f);

        // a version without attachments reads the same profile, minus files
        let mut pt = postcard::to_allocvec(&st).unwrap();
        let mut ext = Extensions::of(&st).unwrap();
        ext.0.retain(|(t, _)| *t != EXT_ATTACHMENTS);
        pt.extend_from_slice(&postcard::to_allocvec(&ext).unwrap());
        let (_, loaded) = Sealer::open(&sealer.seal(&pt), None, Some(key)).unwrap();
        assert_eq!(loaded.history[&ConvId::Direct([9; 32])].len(), 3);
        assert!(loaded.files.is_empty());
    }

    #[test]
    fn request_ids_stay_in_the_lower_half() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        st.next_req = 0x7fff_fffe;
        assert_eq!(st.alloc_req(), 0x7fff_fffe);
        assert_eq!(st.alloc_req(), 0x7fff_ffff);
        assert_eq!(st.alloc_req(), 1);
        assert_eq!(st.alloc_req(), 2);
        st.next_req = 0;
        assert_eq!(st.alloc_req(), 1);
        st.next_req = u32::MAX;
        assert_eq!(st.alloc_req(), 0x7fff_ffff);
        assert_eq!(st.alloc_req(), 1);
    }
}
