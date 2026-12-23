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

use crate::api::{
    AlertSettings, ConvId, DeviceChoice, MessageStatus, MessageView, MsgId, Relay, VoiceSettings,
};
use crate::content::{DirectContent, FileRef, GroupState};
use crate::wallet::Stock;
use anyhow::{Context, Result, bail};
use hearth_crypto::devices::{Device, Devices, Root, SignedDevices};
use hearth_crypto::identity::{Identity, IdentitySecret};
use hearth_crypto::prims::{Aead, random, sha256};
use hearth_crypto::seal::GroupSeal;
use hearth_crypto::sender_key::{GroupId, GroupKeyStore, GroupMessage, OwnSenderKey};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::IdentityKey;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use zeroize::Zeroizing;

const MAGIC: &[u8; 5] = b"HRTH\x03";
pub const HISTORY_PER_CONV: usize = 5000;
const SEEN_IDS: usize = 20_000;
/// Envelopes no group could open yet, kept until the invite arrives: at most
/// this many, and this many bytes.
pub const PENDING_SEALED_MAX: usize = 256;
pub const PENDING_SEALED_BYTES: usize = 4 << 20;
/// Requests of strangers waiting for an answer ([`State::requests`]): IDs
/// are free, so past this many, those of new strangers are dropped.
pub const REQUESTS_MAX: usize = 100;

#[derive(Clone, Serialize, Deserialize)]
pub struct Contact {
    pub name: String,
    pub announced: Option<String>,
    pub accepted: bool,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    /// Seconds after which our messages with them disappear.
    pub lifetime: Option<u32>,
    pub profile_sent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub state: GroupState,
    /// False for a stranger's invitation until the user takes it.
    pub accepted: bool,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    /// The secrets the group had before its last changes, newest first: they
    /// still open envelopes sealed by members who had not heard of a change.
    pub old_secrets: Vec<[u8; 32]>,
}

/// Secrets of a group kept after it changes ([`Group::old_secrets`]).
pub const OLD_SECRETS: usize = 2;

impl Group {
    pub fn new(state: GroupState, accepted: bool) -> Self {
        Self {
            state,
            accepted,
            unread: 0,
            muted: false,
            pinned: false,
            old_secrets: Vec::new(),
        }
    }

    /// Whether `state`, sent by `from`, may replace this group's: only from
    /// the administrator, who may name another, and only newer (no rollback).
    /// Two devices of theirs may make the same version: everyone keeps the
    /// same one of the two.
    pub fn accepts(&self, from: &IdentityKey, state: &GroupState) -> bool {
        let rank = |s: &GroupState| (s.version, sha256(&[&postcard::to_allocvec(s).unwrap()]));
        self.state.admin == *from && rank(state) > rank(&self.state)
    }

    /// Leave as its admin: hand the group, without `me` and with a new
    /// secret, to the next member. Whether there was one to take it (the
    /// state to tell the others); a member who is not the admin just goes.
    pub fn hand_over(&mut self, me: &IdentityKey) -> bool {
        if self.state.admin != *me {
            return false;
        }
        self.state.members.retain(|m| m != me);
        let Some(&next) = self.state.members.first() else {
            return false;
        };
        self.state.admin = next;
        self.state.version += 1;
        self.rotate_secret();
        true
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
    /// Devices, or people whose devices we do not know yet.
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
    /// Handed to the present connection, which delivers it unless the relay
    /// refuses.
    #[serde(skip)]
    pub sent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PendingPlain {
    pub content: DirectContent,
    pub created: u64,
    pub msg: Option<(ConvId, MsgId)>,
}

/// A sealed group message for someone whose devices we do not know yet.
#[derive(Clone, Serialize, Deserialize)]
pub struct PendingEnvelope {
    pub payload: Vec<u8>,
    pub msg: Option<(ConvId, MsgId)>,
}

/// What we know of someone, contact or not, to write to them.
#[derive(Clone, Serialize, Deserialize)]
pub struct Person {
    pub devices: Devices,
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

#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    /// The keys of this device.
    pub identity: IdentitySecret,
    /// Our ID.
    pub me: IdentityKey,
    /// The key behind it, on the main device only.
    pub root: Option<Root>,
    pub own_devices: SignedDevices,
    pub people: HashMap<IdentityKey, Person>,
    /// The version of our list that each device was told.
    pub list_sent: HashMap<IdentityKey, u64>,
    /// The version that each device of others writes to.
    pub heard: HashMap<IdentityKey, u64>,
    /// When the user last changed something our devices share.
    pub did: HashMap<(u8, ConvId), u64>,
    pub display_name: String,
    pub prekeys: PrekeyStore,
    pub sessions: SessionStore,
    pub group_keys: GroupKeyStore,
    pub own_keys: HashMap<GroupId, OwnGroupKey>,
    pub contacts: HashMap<IdentityKey, Contact>,
    pub groups: HashMap<GroupId, Group>,
    /// Who the user wants to hear nothing from, and the names they had; none
    /// is a contact.
    pub blocked: BTreeMap<IdentityKey, String>,
    pub history: HashMap<ConvId, VecDeque<MessageView>>,
    pub outbox: VecDeque<OutboxItem>,
    /// By device, or by person while we do not know their devices.
    pub pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pub pending_envelopes: HashMap<IdentityKey, VecDeque<PendingEnvelope>>,
    pub pending_group: VecDeque<PendingGroup>,
    pub pending_sealed: VecDeque<PendingSealed>,
    pub relay: Option<Relay>,
    pub seen: VecDeque<MsgId>,
    #[serde(skip)]
    pub seen_set: HashSet<MsgId>,
    pub next_req: u32,
    pub voice: VoiceSettings,
    pub updates: bool,
    pub devices: DeviceChoice,
    pub alerts: AlertSettings,
    /// How loud people are in calls, in percent, when not 100.
    pub volumes: HashMap<IdentityKey, u8>,
    /// How to fetch the file of a message in the history.
    pub files: HashMap<MsgId, FileRef>,
    /// What pays for uploads, shared with those in progress.
    pub tokens: Arc<Mutex<Stock>>,
    /// It comes from a backup, and others have not been told yet.
    pub restored: bool,
    /// What the user calls our devices.
    pub device_names: HashMap<IdentityKey, String>,
    /// The main device took this one off the list.
    pub removed: bool,
}

/// What a device that joins an identity gets of its profile: all but keys,
/// which each device has of its own, and settings.
#[derive(Serialize, Deserialize)]
pub struct ProfileCopy {
    pub me: IdentityKey,
    pub own_devices: SignedDevices,
    device_names: HashMap<IdentityKey, String>,
    people: HashMap<IdentityKey, Person>,
    display_name: String,
    contacts: HashMap<IdentityKey, Contact>,
    groups: HashMap<GroupId, Group>,
    blocked: BTreeMap<IdentityKey, String>,
    history: HashMap<ConvId, Vec<MessageView>>,
    files: HashMap<MsgId, FileRef>,
    seen: VecDeque<MsgId>,
}

/// The largest [`ProfileCopy`], as encoded; older messages stay out of it.
const COPY_MAX: usize = 16 << 20;

impl State {
    /// A new person, whose only device has the keys `identity`.
    pub fn new(identity: IdentitySecret, now: u64) -> Self {
        let root = Root::generate();
        let device = Identity::from_secret(&identity).expect("our own keys");
        let device = Device::joining(&device, &root.public());
        let own_devices = root.sign(1, vec![device]).expect("one device");
        Self {
            identity,
            me: root.public(),
            root: Some(root),
            own_devices,
            people: HashMap::new(),
            list_sent: HashMap::new(),
            heard: HashMap::new(),
            did: HashMap::new(),
            display_name: String::new(),
            prekeys: PrekeyStore::new(now),
            sessions: SessionStore::default(),
            group_keys: GroupKeyStore::default(),
            own_keys: HashMap::new(),
            contacts: HashMap::new(),
            groups: HashMap::new(),
            blocked: BTreeMap::new(),
            history: HashMap::new(),
            outbox: VecDeque::new(),
            pending_plain: HashMap::new(),
            pending_envelopes: HashMap::new(),
            pending_group: VecDeque::new(),
            pending_sealed: VecDeque::new(),
            relay: None,
            seen: VecDeque::new(),
            seen_set: HashSet::new(),
            next_req: 1,
            voice: VoiceSettings::default(),
            updates: true,
            devices: DeviceChoice::default(),
            alerts: AlertSettings::default(),
            volumes: HashMap::new(),
            files: HashMap::new(),
            tokens: Arc::default(),
            restored: false,
            device_names: HashMap::new(),
            removed: false,
        }
    }

    /// Whether nobody would lose anything if another profile took the place
    /// of this one.
    pub fn is_new(&self) -> bool {
        self.contacts.is_empty() && self.groups.is_empty()
    }

    /// This profile for another of our devices ([`ProfileCopy`]), encoded.
    pub fn copy(&self) -> Vec<u8> {
        self.copy_within(COPY_MAX)
    }

    fn copy_within(&self, max: usize) -> Vec<u8> {
        let mut last = HISTORY_PER_CONV;
        loop {
            let copy = postcard::to_allocvec(&self.copy_of(last)).expect("our own profile");
            if copy.len() <= max || last == 0 {
                return copy;
            }
            last /= 2;
        }
    }

    /// With the `last` messages of each conversation.
    fn copy_of(&self, last: usize) -> ProfileCopy {
        let recent = |h: &VecDeque<MessageView>| {
            let mut h: Vec<_> = h.range(h.len().saturating_sub(last)..).cloned().collect();
            // this device sends them
            for m in h.iter_mut().filter(|m| m.status == MessageStatus::Pending) {
                m.status = MessageStatus::Sent;
            }
            h
        };
        let history: HashMap<_, _> = self.history.iter().map(|(c, h)| (*c, recent(h))).collect();
        let shown: HashSet<_> = history.values().flatten().map(|m| m.id).collect();
        let files = self.files.iter().filter(|(id, _)| shown.contains(*id));
        ProfileCopy {
            me: self.me,
            own_devices: self.own_devices.clone(),
            device_names: self.device_names.clone(),
            people: self.people.clone(),
            display_name: self.display_name.clone(),
            contacts: self.contacts.clone(),
            groups: self.groups.clone(),
            blocked: self.blocked.clone(),
            files: files.map(|(id, f)| (*id, f.clone())).collect(),
            history,
            seen: self.seen.clone(),
        }
    }

    /// This device becomes one of those of `c`.
    pub fn take_copy(&mut self, c: ProfileCopy) {
        let history = c.history.into_iter().map(|(c, h)| (c, h.into()));
        *self = Self {
            me: c.me,
            root: None,
            own_devices: c.own_devices,
            device_names: c.device_names,
            people: c.people,
            display_name: c.display_name,
            contacts: c.contacts,
            groups: c.groups,
            blocked: c.blocked,
            history: history.collect(),
            files: c.files,
            seen_set: c.seen.iter().copied().collect(),
            seen: c.seen,
            // told of the identity this device leaves
            list_sent: HashMap::new(),
            ..self.clone()
        };
    }

    /// A copy to open elsewhere or later, sealed with `passphrase`. This
    /// profile lives on, so the copy has none of what may serve only once:
    /// the keys that encrypt what we send, and tokens.
    pub fn backup(&self, passphrase: &str) -> Result<Vec<u8>> {
        anyhow::ensure!(!passphrase.is_empty(), "a backup needs a passphrase");
        let mut copy = Self {
            tokens: Arc::default(),
            restored: true,
            ..self.clone()
        };
        copy.sessions.stop_sending();
        copy.own_keys.clear();
        Sealer::create(Some(passphrase))?.encrypt(&copy)
    }

    /// Whether the user took `id` as a contact.
    pub fn trusts(&self, id: &IdentityKey) -> bool {
        self.contacts.get(id).is_some_and(|c| c.accepted)
    }

    /// Strangers who wrote and groups they invited us to, unanswered.
    pub fn requests(&self) -> usize {
        self.contacts.values().filter(|c| !c.accepted).count()
            + self.groups.values().filter(|g| !g.accepted).count()
    }

    /// Whether what `from` sent is dropped: they are blocked and it is not
    /// what keeps a group we share working, or they are one stranger too
    /// many.
    pub fn ignores(&self, from: &IdentityKey, content: &DirectContent) -> bool {
        use DirectContent::*;
        let blocked = self.blocked.contains_key(from);
        match content {
            GroupLeave { .. } | SenderKey(_) | VoicePresence { .. } => false,
            GroupState(s) if self.groups.contains_key(&s.id) => false,
            GroupState(_) => blocked || !self.trusts(from) && self.requests() >= REQUESTS_MAX,
            Message(_) | Profile { .. } => {
                blocked || !self.contacts.contains_key(from) && self.requests() >= REQUESTS_MAX
            }
            _ => blocked,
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

    /// Keeps the last [`HISTORY_PER_CONV`] messages; older ones take their
    /// file with them.
    pub fn push_history(&mut self, m: MessageView) {
        let h = self.history.entry(m.conv).or_default();
        h.push_back(m);
        // one in, at most one out
        if h.len() > HISTORY_PER_CONV
            && let Some(old) = h.pop_front()
        {
            self.files.remove(&old.id);
        }
    }

    /// Forgets a conversation, and the files of its messages.
    pub fn forget(&mut self, conv: &ConvId) {
        for m in self.history.remove(conv).into_iter().flatten() {
            self.files.remove(&m.id);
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
    /// A key derived from `passphrase`, or without one a random key, to
    /// store apart from the state ([`Sealer::stored_key`]).
    fn create(passphrase: Option<&str>) -> Result<Self> {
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
    fn stored_key(&self) -> Option<&[u8; 32]> {
        (self.kdf == 0).then_some(&*self.key)
    }

    /// Whether a passphrase protects the profile.
    pub fn has_passphrase(&self) -> bool {
        self.kdf == 1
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
            (1, None) => bail!(Locked::NeedsPassphrase),
            (0, _) => {
                let k = key_file.context("missing state key")?;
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
        let pt = Zeroizing::new(pt);
        let mut st: State = postcard::from_bytes(&pt).context("decode state")?;
        st.seen_set = st.seen.iter().copied().collect();
        Ok((Self { key, kdf, salt }, st))
    }

    /// Serialise + encrypt (fast, on the caller's thread).
    pub fn encrypt(&self, st: &State) -> Result<Vec<u8>> {
        Ok(self.seal(&Zeroizing::new(postcard::to_allocvec(st)?)))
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
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use fs::write_private;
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
        /// The key file does not match the sealer yet: the next save fixes it.
        key_changed: bool,
        _lock: File,
    }

    pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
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
                        key_changed: false,
                        _lock: lock,
                    },
                    st,
                ))
            } else {
                let st = State::new(hearth_crypto::Identity::generate().to_secret(), now);
                let mut s = Storage {
                    dir: dir.to_path_buf(),
                    sealer: Sealer::create(passphrase)?,
                    key_changed: true,
                    _lock: lock,
                };
                s.save_blocking(&s.sealer.encrypt(&st)?)?;
                Ok((s, st))
            }
        }

        /// Seal the profile with `passphrase` from the next save on, or
        /// without one with a random key kept beside it.
        pub fn set_passphrase(&mut self, passphrase: Option<&str>) -> Result<()> {
            self.sealer = Sealer::create(passphrase)?;
            self.key_changed = true;
            Ok(())
        }

        /// The profile of a backup, which replaces this one at the next save.
        pub fn restore(&mut self, backup: &[u8], passphrase: &str) -> Result<State> {
            let (sealer, st) = Sealer::open(backup, Some(passphrase), None)?;
            (self.sealer, self.key_changed) = (sealer, true);
            Ok(st)
        }

        /// Where files sent and received are cached (sealed).
        pub fn files_dir(&self) -> Option<PathBuf> {
            Some(self.dir.join("files"))
        }

        /// Write the sealed state. A new random key is written before the
        /// state it opens, and a key a passphrase replaced is removed after:
        /// whatever stops the save, the state on disk still opens. A key that
        /// cannot be removed fails the save (the next one tries again): left
        /// next to the state, it would open it without the passphrase.
        pub fn save_blocking(&mut self, data: &[u8]) -> Result<()> {
            let key = self.dir.join("state.key");
            if self.key_changed
                && let Some(k) = self.sealer.stored_key()
            {
                write_private(&key, k)?;
            }
            let tmp = self.dir.join("state.hearth.tmp");
            write_private(&tmp, data)?;
            std::fs::rename(&tmp, self.dir.join("state.hearth"))?;
            if self.key_changed && self.sealer.has_passphrase() {
                match std::fs::remove_file(&key) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        bail!("could not remove the old state key: {e}")
                    }
                    _ => {}
                }
            }
            self.key_changed = false;
            Ok(())
        }

        /// Write the encrypted state (synchronously, off the async workers' budget).
        pub fn persist(
            &mut self,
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

    /// Write the sealed state and, in the same transaction, its key, or
    /// delete the key when a passphrase gives it; resolves once durable.
    async fn put(db: &Database, profile: &str, state: &[u8], key: Option<&[u8; 32]>) -> Result<()> {
        let tx: IdbTransaction = db
            .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
            .map_err(js_err)?;
        let store = tx.object_store(STORE).map_err(js_err)?;
        let k_key = JsValue::from_str(&format!("{profile}/key"));
        match key {
            Some(k) => store.put_with_key(&Uint8Array::from(&k[..]), &k_key),
            None => store.delete(&k_key),
        }
        .map_err(js_err)?;
        store
            .put_with_key(
                &Uint8Array::from(state),
                &JsValue::from_str(&format!("{profile}/state")),
            )
            .map_err(js_err)?;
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
                let sealer = Sealer::create(passphrase)?;
                let st = State::new(hearth_crypto::Identity::generate().to_secret(), now);
                let bytes = sealer.encrypt(&st)?;
                tracing::debug!("storage: new profile created, saving");
                put(&db, profile, &bytes, sealer.stored_key()).await?;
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

        /// The profile of a backup, which replaces this one at the next save.
        pub fn restore(&mut self, backup: &[u8], passphrase: &str) -> Result<State> {
            let (sealer, st) = Sealer::open(backup, Some(passphrase), None)?;
            self.sealer = sealer;
            Ok(st)
        }

        /// No file cache in the browser.
        pub fn files_dir(&self) -> Option<std::path::PathBuf> {
            None
        }

        /// Seal the profile with `passphrase` from the next save on, or
        /// without one with a random key kept beside it.
        pub fn set_passphrase(&mut self, passphrase: Option<&str>) -> Result<()> {
            self.sealer = Sealer::create(passphrase)?;
            Ok(())
        }

        /// Start an asynchronous write; completion is reported as
        /// `Internal::Saved`. The key goes with every state (32 bytes), so
        /// a state never lands without the key that opens it.
        pub fn persist(
            &mut self,
            data: Vec<u8>,
            notify: &tokio::sync::mpsc::UnboundedSender<Internal>,
        ) -> Persist {
            let (db, profile, notify) = (self.db.clone(), self.profile.clone(), notify.clone());
            let key = self.sealer.stored_key().copied().map(Zeroizing::new);
            crate::rt::spawn(async move {
                let r = put(&db, &profile, &data, key.as_deref())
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
    use crate::api::AttachmentView;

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
            lifetime: None,
            version: 1,
        };
        st.groups.insert(id, Group::new(state, true));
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
        assert!(
            gr.accepts(&admin, &next(2, member)),
            "the admin hands the role over"
        );
    }

    #[test]
    fn an_admin_who_leaves_hands_the_group_over() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let (g, first) = group(&mut st, "g");
        let gr = st.groups.get_mut(&g).unwrap();
        let before = gr.state.clone();
        assert!(!gr.hand_over(&[2; 32]), "a member just goes");
        assert_eq!(gr.state, before);
        assert!(gr.hand_over(&[1; 32]));
        assert_eq!(
            (gr.state.admin, &gr.state.members[..]),
            ([2; 32], &[[2; 32]][..])
        );
        assert_eq!(gr.state.version, 2);
        assert_ne!(gr.state.secret, first, "the one who left cannot read on");
        // the last member leaves nobody to hand it to
        assert!(!gr.hand_over(&[2; 32]));
        assert!(gr.state.members.is_empty());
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
        let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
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
        assert!(s.sealer.has_passphrase());
        assert!(!dir.join("state.key").exists());
        drop(s);
        let locked = |p| Locked::of(&format!("{:#}", Storage::open(&dir, p, 0).err().unwrap()));
        assert_eq!(locked(Some("wrong")), Some(Locked::WrongPassphrase));
        assert_eq!(locked(None), Some(Locked::NeedsPassphrase));
        assert!(Storage::open(&dir, Some("correct horse"), 0).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_passphrase_is_set_changed_and_removed() {
        let dir = std::env::temp_dir().join(format!("hearth-store-{}", hex(&random::<8>())));
        let save = |s: &mut Storage, st: &State| {
            let b = s.sealer.encrypt(st).unwrap();
            s.save_blocking(&b).unwrap();
        };
        let (mut s, mut st) = Storage::open(&dir, None, 0).unwrap();
        assert!(!s.sealer.has_passphrase());
        assert!(dir.join("state.key").exists());
        st.display_name = "alice".into();
        s.set_passphrase(Some("first")).unwrap();
        assert!(s.sealer.has_passphrase());
        save(&mut s, &st);
        assert!(
            !dir.join("state.key").exists(),
            "the passphrase replaces it"
        );
        drop(s);
        assert!(Storage::open(&dir, None, 0).is_err());
        let (mut s, st) = Storage::open(&dir, Some("first"), 0).unwrap();
        assert_eq!(st.display_name, "alice");
        s.set_passphrase(Some("second")).unwrap();
        save(&mut s, &st);
        drop(s);
        assert!(Storage::open(&dir, Some("first"), 0).is_err());
        let (mut s, st) = Storage::open(&dir, Some("second"), 0).unwrap();
        // an empty passphrase is none
        s.set_passphrase(Some("")).unwrap();
        assert!(!s.sealer.has_passphrase());
        save(&mut s, &st);
        drop(s);
        let (mut s, st) = Storage::open(&dir, None, 0).unwrap();
        assert_eq!(st.display_name, "alice");
        assert!(!s.sealer.has_passphrase());
        // a key that cannot be removed (here a directory in its place) fails
        // the save, and the next save tries again
        std::fs::remove_file(dir.join("state.key")).unwrap();
        std::fs::create_dir_all(dir.join("state.key").join("x")).unwrap();
        s.set_passphrase(Some("third")).unwrap();
        let b = s.sealer.encrypt(&st).unwrap();
        let e = s.save_blocking(&b).unwrap_err();
        assert!(e.to_string().contains("old state key"), "{e}");
        std::fs::remove_dir_all(dir.join("state.key")).unwrap();
        std::fs::write(dir.join("state.key"), [0u8; 32]).unwrap();
        save(&mut s, &st);
        assert!(!dir.join("state.key").exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_passphrase_gives_the_key_other_argon2id_implementations_give() {
        // argon2-cffi: Argon2id, 64 MiB, 3 passes, 1 lane
        let salt = std::array::from_fn(|i| i as u8);
        let key = argon2_key("correct horse", &salt).unwrap();
        assert_eq!(
            hex(&key[..]),
            "e3c889ca40ed01e6b6771fc8a5bf16e35ad60b41c9bd5d7e6d63adf51e50b0fd"
        );
    }

    #[test]
    fn a_state_file_cut_short_or_foreign_is_corrupted() {
        let sealer = Sealer::create(None).unwrap();
        let key = sealer.stored_key().unwrap().to_vec();
        let error = |b: &[u8]| match Sealer::open(b, None, Some(key.clone())) {
            Ok(_) => panic!("{} bytes opened", b.len()),
            Err(e) => e.to_string(),
        };
        // sealing nothing leaves the header, the nonce and the tag alone
        let empty = sealer.seal(&[]);
        assert_eq!(error(&empty), "decode state", "long enough to decrypt");
        assert_eq!(error(&empty[..empty.len() - 1]), "state file corrupted");
        assert_eq!(error(&[]), "state file corrupted");
        let mut foreign = empty;
        foreign[0] ^= 1;
        assert_eq!(error(&foreign), "state file corrupted");
    }

    #[test]
    fn message_ids_are_new_once_and_the_oldest_are_forgotten() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let id = |n: usize| (n as u128).to_be_bytes();
        for n in 0..SEEN_IDS {
            assert!(st.mark_seen(id(n)));
        }
        assert!(!st.mark_seen(id(0)), "all of them are remembered");
        assert_eq!(st.seen.len(), SEEN_IDS);
        assert!(st.mark_seen(id(SEEN_IDS)));
        assert_eq!((st.seen.len(), st.seen_set.len()), (SEEN_IDS, SEEN_IDS));
        assert!(!st.mark_seen(id(1)));
        assert!(st.mark_seen(id(0)), "the oldest made room");
    }

    #[test]
    fn locks_are_told_apart_from_other_errors() {
        assert_eq!(
            Locked::of("wrong passphrase"),
            Some(Locked::WrongPassphrase)
        );
        assert_eq!(
            Locked::of(&Locked::NeedsPassphrase.to_string()),
            Some(Locked::NeedsPassphrase)
        );
        assert_eq!(Locked::of("state file corrupted"), None);
        assert_eq!(Locked::of("not the wrong passphrase"), None);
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
            reply: None,
            edited: false,
            reactions: Vec::new(),
            expires: None,
            call: None,
        }
    }

    #[test]
    fn attachments_survive_a_save() {
        let sealer = Sealer::create(None).unwrap();
        let key = sealer.stored_key().unwrap().to_vec();
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let a = AttachmentView {
            name: "cat.png".into(),
            mime: "image/png".into(),
            size: 1234,
            dims: Some((640, 480)),
            duration_ms: None,
        };
        let f = FileRef {
            blob: [3; 16],
            key: [4; 32],
            size: 1234,
            name: a.name.clone(),
            mime: a.mime.clone(),
            dims: a.dims,
            duration_ms: None,
        };
        st.push_history(message(1, Some(a.clone()))); // uploaded
        st.push_history(message(2, Some(a.clone()))); // upload never finished
        st.push_history(message(3, None));
        st.files.insert([1; 16], f.clone());
        st.voice.noise_suppression = false;
        st.devices.input = Some(crate::api::AudioDevice {
            id: "alsa:hw:1,0".into(),
            name: "USB Microphone".into(),
        });
        let (_, loaded) = Sealer::open(&sealer.encrypt(&st).unwrap(), None, Some(key)).unwrap();
        let h = &loaded.history[&ConvId::Direct([9; 32])];
        assert_eq!(h[0].attachment.as_ref(), Some(&a));
        assert_eq!(h[1].attachment.as_ref(), Some(&a));
        assert_eq!(h[2].attachment, None);
        assert_eq!(loaded.files, st.files);
        assert_eq!((loaded.voice, &loaded.devices), (st.voice, &st.devices));
    }

    #[test]
    fn messages_that_go_take_their_files() {
        let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), 0);
        let f = FileRef {
            blob: [3; 16],
            key: [4; 32],
            size: 1,
            name: "a".into(),
            mime: "text/plain".into(),
            dims: None,
            duration_ms: None,
        };
        st.push_history(message(1, None));
        st.files.insert([1; 16], f.clone());
        st.push_history(message(2, None));
        st.files.insert([2; 16], f.clone());
        // the oldest message falls out of the history
        for _ in 2..HISTORY_PER_CONV {
            st.push_history(message(3, None));
        }
        assert_eq!(st.files.len(), 2);
        st.push_history(message(3, None));
        assert_eq!(st.files.keys().collect::<Vec<_>>(), [&[2; 16]]);
        assert_eq!(st.history[&ConvId::Direct([9; 32])].len(), HISTORY_PER_CONV);
        // a forgotten conversation
        st.files.insert([5; 16], f);
        st.forget(&ConvId::Direct([9; 32]));
        assert!(st.history.is_empty());
        assert_eq!(st.files.keys().collect::<Vec<_>>(), [&[5; 16]]);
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

    #[test]
    fn a_device_takes_the_whole_copy() {
        let mut st = State::new(Identity::generate().to_secret(), 0);
        // one of each, as a map gives its entries in no set order
        let other = State::new(Identity::generate().to_secret(), 0);
        let devices = other.own_devices.verify(&other.me).unwrap();
        st.people.insert(other.me, Person { devices });
        st.display_name = "Ada".into();
        st.device_names.insert(other.me, "Laptop".into());
        st.blocked.insert(other.me, "Eve".into());
        group(&mut st, "a");
        let m = message(1, None);
        let file = FileRef {
            blob: [1; 16],
            key: [2; 32],
            size: 1,
            name: String::new(),
            mime: String::new(),
            dims: None,
            duration_ms: None,
        };
        st.files.insert(m.id, file);
        st.push_history(m);
        st.mark_seen([7; 16]);

        let mut new = State::new(Identity::generate().to_secret(), 0);
        new.list_sent.insert(other.me, 1);
        new.take_copy(postcard::from_bytes(&st.copy()).unwrap());
        assert!(new.copy() == st.copy());
        assert!(new.root.is_none());
        assert!(new.list_sent.is_empty(), "nobody knows the new list");
    }

    #[test]
    fn the_copy_for_another_device_has_the_latest_messages_that_fit() {
        let mut st = State::new(Identity::generate().to_secret(), 0);
        let conv = message(0, None).conv;
        for n in 0..100 {
            let mut m = message(n, None);
            (m.status, m.body) = (MessageStatus::Pending, "x".repeat(100));
            let file = FileRef {
                blob: [n; 16],
                key: [n; 32],
                size: 1,
                name: String::new(),
                mime: String::new(),
                dims: None,
                duration_ms: None,
            };
            st.files.insert(m.id, file);
            st.push_history(m);
        }
        st.mark_seen([7; 16]);
        let open = |copy: &[u8]| postcard::from_bytes::<ProfileCopy>(copy).unwrap();
        let all = st.copy();
        assert_eq!(open(&all).history[&conv].len(), 100);
        let whole = open(&st.copy_within(all.len()));
        assert_eq!(whole.history[&conv].len(), 100);
        let part = open(&st.copy_within(all.len() - 1));
        let kept = &part.history[&conv];
        // half of the most a conversation has, until it fits
        assert_eq!(kept.len(), HISTORY_PER_CONV >> 6);
        assert_eq!(kept.last().unwrap().id, message(99, None).id);
        assert_eq!(part.files.len(), kept.len(), "those of its messages");
        assert_eq!(open(&st.copy_within(0)).history[&conv].len(), 0);

        let mut new = State::new(Identity::generate().to_secret(), 0);
        new.take_copy(part);
        assert_eq!(new.me, st.me);
        let sent = |m: &MessageView| m.status == MessageStatus::Sent;
        assert!(new.history[&conv].iter().all(sent), "by the other device");
        assert!(!new.mark_seen([7; 16]));
    }
}
