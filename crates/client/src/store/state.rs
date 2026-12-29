//! What a profile holds.

use super::history::{History, Pages};
use super::seal::Sealer;
use crate::api::{
    AlertSettings, Appearance, AttachmentView, ConvId, DeviceChoice, MessageStatus, MessageView,
    MsgId, PickerSettings, ProxySettings, PushToTalk, Relay, Sharing, Status, VoiceSettings,
};
use crate::content::{DirectContent, FileRef, Message, Part};
use crate::group::Group;
use crate::seen::{self, Seen};
use crate::transfer::OnDisk;
use crate::wallet::Stock;
use anyhow::Result;
use hearth_crypto::devices::{Device, Devices, Root, SignedDevices};
use hearth_crypto::identity::{Identity, IdentitySecret};
use hearth_crypto::seal::SharedSeal;
use hearth_crypto::sender_key::{GroupId, GroupKeyStore, GroupMessage, OwnSenderKey};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::IdentityKey;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

pub const HISTORY_PER_CONV: usize = 5000;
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
    pub picture: Option<Arc<Vec<u8>>>,
    pub status: Option<Status>,
    pub accepted: bool,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    /// Seconds after which our messages with them disappear.
    pub lifetime: Option<u32>,
    pub profile_sent: bool,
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
    #[serde(with = "serde_bytes")]
    pub payload: Vec<u8>,
    pub msg: Option<(ConvId, MsgId)>,
    pub created: u64,
    pub ephemeral: bool,
    /// The handshake in it, of a session with its one recipient, if the relay
    /// keeps the message until they get it.
    pub handshake: Option<[u8; 32]>,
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
    #[serde(with = "serde_bytes")]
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
    pub picture: Option<Arc<Vec<u8>>>,
    pub status: Option<Status>,
    pub sharing: Sharing,
    /// By device, the key of what we say to it, and since when.
    pub status_given: HashMap<IdentityKey, (SharedSeal, u64)>,
    /// By device, the key of what it says to us.
    pub status_keys: HashMap<IdentityKey, SharedSeal>,
    pub prekeys: PrekeyStore,
    pub sessions: SessionStore,
    pub group_keys: GroupKeyStore,
    pub own_keys: HashMap<GroupId, OwnGroupKey>,
    pub contacts: HashMap<IdentityKey, Contact>,
    pub groups: HashMap<GroupId, Group>,
    /// Groups we asked to join, and the administrators who may answer.
    pub joining: HashMap<GroupId, BTreeSet<IdentityKey>>,
    /// Who the user wants to hear nothing from, and the names they had; none
    /// is a contact.
    pub blocked: BTreeMap<IdentityKey, String>,
    pub history: HashMap<ConvId, History>,
    pub outbox: VecDeque<OutboxItem>,
    /// By device, or by person while we do not know their devices.
    pub pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pub pending_envelopes: HashMap<IdentityKey, VecDeque<PendingEnvelope>>,
    pub pending_group: VecDeque<PendingGroup>,
    pub pending_sealed: VecDeque<PendingSealed>,
    pub relay: Option<Relay>,
    pub seen: Seen,
    pub next_req: u32,
    pub voice: VoiceSettings,
    pub push_to_talk: PushToTalk,
    pub updates: bool,
    /// Whether the graphics card may encode and decode videos.
    pub graphics_card: bool,
    /// Whether a screen we show is heard too.
    pub screen_sound: bool,
    pub appearance: Appearance,
    pub proxy: ProxySettings,
    pub picker: PickerSettings,
    pub language: Option<String>,
    pub devices: DeviceChoice,
    pub alerts: AlertSettings,
    /// How loud people are in calls, in percent, when not 100.
    pub volumes: HashMap<IdentityKey, u8>,
    /// How to fetch the file of a message in the history.
    pub files: HashMap<MsgId, FileRef>,
    /// Files on their way to the relay.
    pub uploads: HashMap<MsgId, Outgoing>,
    /// Files being saved: of which conversation, and where to.
    pub saves: HashMap<MsgId, (ConvId, String)>,
    /// What pays for uploads, shared with those in progress.
    pub tokens: Arc<Mutex<Stock>>,
    /// It comes from a backup, and others have not been told yet.
    pub restored: bool,
    /// What the user calls our devices.
    pub device_names: HashMap<IdentityKey, String>,
    /// The main device took this one off the list.
    pub removed: bool,
    /// Who is in the voice channel of each group, as they said: it is said
    /// once, so an app that starts again has to know it still.
    pub in_voice: HashMap<GroupId, BTreeSet<IdentityKey>>,
    /// The voice channel this device is in.
    pub entered: Option<GroupId>,
}

/// A file being uploaded; announced once the relay holds all of it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Outgoing {
    pub conv: ConvId,
    pub channel: Option<String>,
    /// Without its file.
    pub message: Message,
    pub view: AttachmentView,
    /// Where to read it again, unless it was only ever in memory.
    pub on_disk: Option<OnDisk>,
    /// Those that the relay has.
    pub parts: Vec<Part>,
    /// When the first of them left.
    pub started: u64,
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
    picture: Option<Arc<Vec<u8>>>,
    status: Option<Status>,
    sharing: Sharing,
    contacts: HashMap<IdentityKey, Contact>,
    groups: HashMap<GroupId, Group>,
    blocked: BTreeMap<IdentityKey, String>,
    pub(super) history: HashMap<ConvId, Vec<MessageView>>,
    pub(super) files: HashMap<MsgId, FileRef>,
    seen: Seen,
    in_voice: HashMap<GroupId, BTreeSet<IdentityKey>>,
}

/// The largest [`ProfileCopy`], as encoded; older messages stay out of it.
const COPY_MAX: usize = 16 << 20;

impl State {
    /// A new person, with one device.
    pub fn new(now: u64) -> Self {
        let root = Root::generate();
        let device = Identity::generate().owned(&root.public());
        let own_devices = root.sign(1, vec![Device::of(&device)]);
        let own_devices = own_devices.expect("one device");
        Self {
            identity: device.to_secret(),
            me: root.public(),
            root: Some(root),
            own_devices,
            people: HashMap::new(),
            list_sent: HashMap::new(),
            heard: HashMap::new(),
            did: HashMap::new(),
            display_name: String::new(),
            picture: None,
            status: None,
            sharing: Sharing::default(),
            status_given: HashMap::new(),
            status_keys: HashMap::new(),
            prekeys: PrekeyStore::new(now),
            sessions: SessionStore::default(),
            group_keys: GroupKeyStore::default(),
            own_keys: HashMap::new(),
            contacts: HashMap::new(),
            groups: HashMap::new(),
            joining: HashMap::new(),
            blocked: BTreeMap::new(),
            history: HashMap::new(),
            outbox: VecDeque::new(),
            pending_plain: HashMap::new(),
            pending_envelopes: HashMap::new(),
            pending_group: VecDeque::new(),
            pending_sealed: VecDeque::new(),
            relay: None,
            seen: Seen::default(),
            next_req: 1,
            voice: VoiceSettings::default(),
            push_to_talk: PushToTalk::default(),
            updates: true,
            graphics_card: true,
            screen_sound: true,
            appearance: Appearance::default(),
            proxy: ProxySettings::default(),
            picker: PickerSettings::default(),
            language: None,
            devices: DeviceChoice::default(),
            alerts: AlertSettings::default(),
            volumes: HashMap::new(),
            files: HashMap::new(),
            uploads: HashMap::new(),
            saves: HashMap::new(),
            tokens: Arc::default(),
            restored: false,
            device_names: HashMap::new(),
            removed: false,
            in_voice: HashMap::new(),
            entered: None,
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

    pub(super) fn copy_within(&self, max: usize) -> Vec<u8> {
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
            picture: self.picture.clone(),
            status: self.status.clone(),
            sharing: self.sharing,
            contacts: self.contacts.clone(),
            groups: self.groups.clone(),
            blocked: self.blocked.clone(),
            files: files.map(|(id, f)| (*id, f.clone())).collect(),
            history,
            seen: self.seen.clone(),
            in_voice: self.in_voice.clone(),
        }
    }

    /// This device becomes one of those of `c`.
    pub fn take_copy(&mut self, c: ProfileCopy) {
        let history = c
            .history
            .into_iter()
            .map(|(c, h)| (c, VecDeque::from(h).into()));
        let device = Identity::from_secret(&self.identity).expect("our own keys");
        *self = Self {
            identity: device.owned(&c.me).to_secret(),
            me: c.me,
            root: None,
            own_devices: c.own_devices,
            device_names: c.device_names,
            people: c.people,
            display_name: c.display_name,
            picture: c.picture,
            status: c.status,
            sharing: c.sharing,
            contacts: c.contacts,
            groups: c.groups,
            blocked: c.blocked,
            history: history.collect(),
            files: c.files,
            seen: c.seen,
            in_voice: c.in_voice,
            entered: None,
            uploads: HashMap::new(),
            saves: HashMap::new(),
            // told of the identity this device leaves
            list_sent: HashMap::new(),
            status_given: HashMap::new(),
            status_keys: HashMap::new(),
            ..self.clone()
        };
    }

    /// A copy to open elsewhere or later, sealed with `passphrase`. This
    /// profile lives on, so the copy has none of what may serve only once:
    /// the keys that encrypt what we send, and tokens. Nor the proxy, which is
    /// that of this network.
    pub fn backup(&self, passphrase: &str) -> Result<Vec<u8>> {
        anyhow::ensure!(!passphrase.is_empty(), "a backup needs a passphrase");
        let mut copy = Self {
            tokens: Arc::default(),
            proxy: ProxySettings::default(),
            restored: true,
            status_given: HashMap::new(),
            // those who are there by then say so
            in_voice: HashMap::new(),
            entered: None,
            uploads: HashMap::new(),
            saves: HashMap::new(),
            ..self.clone()
        };
        copy.sessions.stop_sending();
        copy.own_keys.clear();
        // a single file, with the messages and no pages
        let copy = postcard::to_allocvec(&(Pages::new(), &copy))?;
        Ok(Sealer::create(Some(passphrase))?.seal(copy))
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
            GroupState(s) if self.joining.contains_key(&s.id) => false,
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
                .map(SharedSeal::group)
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
        seen::mark(&mut self.seen, id)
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
