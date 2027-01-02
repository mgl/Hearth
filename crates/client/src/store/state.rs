//! What a profile holds.

use super::history::{History, Pages};
use super::seal::BackupKey;
use crate::api::{
    AlertSettings, Appearance, AttachmentView, Backups, Callers, ConvAlerts, ConvId, DeviceChoice,
    HISTORY_OF_REQUEST, Inviters, Loudness, MAX_PINS, MessageStatus, MessageView, MsgId,
    PickerSettings, Preferences, Privacy, ProxySettings, PushToTalk, REQUESTS_MAX, Relay,
    RelayNames, Sharing, Status, VoiceSettings,
};
use crate::commands::BotCommand;
use crate::content::{DirectContent, FileRef, Message, Part};
use crate::group::Group;
use crate::seen::{self, Seen};
use crate::transfer::OnDisk;
use crate::wallet::Stock;
use anyhow::Result;
use clos_crypto::devices::{Device, Devices, Root, SignedDevices};
use clos_crypto::identity::{Identity, IdentitySecret};
use clos_crypto::prims::random;
use clos_crypto::seal::SharedSeal;
use clos_crypto::sender_key::{GroupId, GroupKeyStore, GroupMessage, OwnSenderKey, Tagged, Tagger};
use clos_crypto::session::SessionStore;
use clos_crypto::x3dh::PrekeyStore;
use clos_proto::{IdentityKey, Pass, Tag};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Envelopes no group could open yet, kept until the invite arrives: at most
/// this many, and this many bytes.
pub const PENDING_SEALED_MAX: usize = 256;
pub const PENDING_SEALED_BYTES: usize = 4 << 20;
/// Messages of our groups whose sender's key has not arrived: at most this
/// many, and this many bytes.
pub const PENDING_GROUP_MAX: usize = 1000;
pub const PENDING_GROUP_BYTES: usize = 8 << 20;
/// The share of a group's messages that one member may have, in percent: past
/// it, their own make place for the others'.
pub(super) const SHARE_OF_MEMBER: usize = 90;
/// Groups that a contact may add us to without asking.
pub const GROUPS_OF_CONTACT: usize = 50;
/// People turned away that are counted, at most.
pub const TURNED_AWAY_MAX: usize = 1000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Contact {
    pub name: String,
    pub announced: Option<String>,
    pub picture: Option<Arc<Vec<u8>>>,
    pub status: Option<Status>,
    pub accepted: bool,
    pub unread: u32,
    pub alerts: ConvAlerts,
    pub pinned: bool,
    /// Seconds after which our messages with them disappear.
    pub lifetime: Option<u32>,
    /// They may call us, when only some may.
    pub calls: bool,
    pub profile_sent: bool,
    /// The user compared our safety number with theirs.
    pub verified: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OwnGroupKey {
    pub key: OwnSenderKey,
    /// Devices, or people whose devices we do not know yet.
    pub sent_to: BTreeSet<IdentityKey>,
    /// Someone who was given it is out of the group. It seals nothing more
    /// once a member does not read what it seals: that member has the secret
    /// of the group, which is all that the one who is out lacks
    /// ([`crate::content::GroupState::all_read`]).
    pub gone: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OutboxItem {
    pub req: u32,
    /// Each with its own tag.
    pub to: Vec<(IdentityKey, Tag)>,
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
    /// It makes a phone ring.
    #[serde(skip)]
    pub rings: bool,
}

impl OutboxItem {
    /// Whether to wake those it is for: they are told of it at once.
    pub fn wakes(&self) -> bool {
        self.msg.is_some() || self.rings
    }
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
    /// For their devices.
    pub tagger: Tagger,
    pub msg: Option<(ConvId, MsgId)>,
}

/// What we know of someone, contact or not, to write to them.
#[derive(Clone, Serialize, Deserialize)]
pub struct Person {
    pub devices: Devices,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PendingGroup {
    pub msg: Tagged,
    pub ts: u64,
}

/// A sealed envelope that none of our groups could open when it arrived.
#[derive(Clone, Serialize, Deserialize)]
pub struct PendingSealed {
    pub ts: u64,
    pub tag: Tag,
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
    /// Those of `people` who wrote and are nothing more to us, the first ones
    /// first; some may have become contacts since.
    pub strangers: VecDeque<IdentityKey>,
    /// What tells the relay that those who write to this device are no
    /// strangers, and the devices that have it.
    pub pass: Pass,
    pub pass_told: HashSet<IdentityKey>,
    /// Those of other devices.
    pub passes: HashMap<IdentityKey, Pass>,
    /// What was dropped of each conversation, until the user saw it.
    pub left_out: HashMap<ConvId, u32>,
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
    pub privacy: Privacy,
    /// Those that `privacy` turned away since it last changed.
    pub turned_away: BTreeSet<IdentityKey>,
    /// Minutes without the user after which the app locks.
    pub auto_lock: Option<u16>,
    /// Whether we say what we read, and are told.
    pub receipts: bool,
    /// The same for what we are typing.
    pub typing: bool,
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
    /// What was being written, by conversation and channel.
    pub drafts: HashMap<(ConvId, Option<String>), String>,
    pub outbox: VecDeque<OutboxItem>,
    /// By device, or by person while we do not know their devices.
    pub pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pub pending_envelopes: HashMap<IdentityKey, VecDeque<PendingEnvelope>>,
    pub pending_group: VecDeque<PendingGroup>,
    pub pending_sealed: VecDeque<PendingSealed>,
    pub relay: Option<Relay>,
    pub relay_names: RelayNames,
    pub seen: Seen,
    pub next_req: u32,
    pub voice: VoiceSettings,
    pub push_to_talk: PushToTalk,
    /// Whether the desktop app goes on once its window is closed.
    pub background: Option<bool>,
    pub updates: bool,
    /// Whether the graphics card may encode and decode videos.
    pub graphics_card: bool,
    /// Whether a screen we show is heard too.
    pub screen_sound: bool,
    /// Whether our messages show what their link leads to.
    pub link_previews: bool,
    /// Whether the antivirus looks at files before they are saved.
    pub file_scan: bool,
    pub appearance: Appearance,
    pub proxy: ProxySettings,
    pub picker: PickerSettings,
    pub preferences: Preferences,
    /// When this device was last connected to the relay, which keeps messages
    /// for so long only; 0 before the first time.
    pub last_there: u64,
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
    /// Who is in a voice room of each group and in which, as they said: it is
    /// said once, so an app that starts again has to know it still.
    pub in_voice: HashMap<GroupId, BTreeMap<IdentityKey, String>>,
    /// The group this device is in a voice room of.
    pub entered: Option<GroupId>,
    pub backups: Backups,
    pub loudness: Loudness,
    /// Our commands, if this profile is a bot's.
    pub bot: Option<Vec<BotCommand>>,
    /// Those of who told us that they are bots, contacts or members.
    pub bots: HashMap<IdentityKey, Vec<BotCommand>>,
    /// The version of our list of devices that the relay took, and when, in
    /// ms: it is not sent again at each start.
    pub devices_kept: Option<(u64, u64)>,
    #[serde(skip)]
    pub held: Held,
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
    /// Whether a photo is sent as it is.
    pub original: bool,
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
    passes: HashMap<IdentityKey, Pass>,
    display_name: String,
    picture: Option<Arc<Vec<u8>>>,
    status: Option<Status>,
    sharing: Sharing,
    privacy: Privacy,
    receipts: bool,
    typing: bool,
    contacts: HashMap<IdentityKey, Contact>,
    groups: HashMap<GroupId, Group>,
    blocked: BTreeMap<IdentityKey, String>,
    pub(super) history: HashMap<ConvId, Vec<MessageView>>,
    pub(super) files: HashMap<MsgId, FileRef>,
    seen: Seen,
    in_voice: HashMap<GroupId, BTreeMap<IdentityKey, String>>,
    bots: HashMap<IdentityKey, Vec<BotCommand>>,
}

/// The largest [`ProfileCopy`], as encoded; older messages stay out of it.
const COPY_MAX: usize = 16 << 20;

/// Messages that a bot keeps of each conversation.
pub const HISTORY_OF_BOT: usize = 200;

/// The place of the oldest message that is not pinned, nor one of ours that
/// people press the buttons of. Not beyond as many as may be: whoever pins
/// could fill the disk.
fn first_to_go(h: &History) -> usize {
    let used = |m: &MessageView| m.outgoing && m.parts.as_ref().is_some_and(|p| !p.rows.is_empty());
    let kept = h.iter().take_while(|m| m.pinned() || used(m)).count();
    if kept <= MAX_PINS { kept } else { 0 }
}

/// The ids of the messages that the conversations hold, and of some that they
/// held: made when it is first asked, then kept up.
#[derive(Clone, Default)]
pub struct Held(OnceCell<(HashSet<MsgId>, usize)>);

impl Held {
    fn has(&self, id: &MsgId, all: &HashMap<ConvId, History>) -> bool {
        let (held, _) = self.0.get_or_init(|| {
            let ids: HashSet<_> = all.values().flat_map(|h| h.iter()).map(|m| m.id).collect();
            let most = 2 * ids.len() + 10_000;
            (ids, most)
        });
        held.contains(id)
    }

    fn add(&mut self, id: MsgId) {
        let Some((held, most)) = self.0.get_mut() else {
            return;
        };
        held.insert(id);
        // most of them are gone: made again without them
        if held.len() > *most {
            self.0.take();
        }
    }
}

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
            strangers: VecDeque::new(),
            pass: random(),
            pass_told: HashSet::new(),
            passes: HashMap::new(),
            left_out: HashMap::new(),
            list_sent: HashMap::new(),
            heard: HashMap::new(),
            did: HashMap::new(),
            display_name: String::new(),
            picture: None,
            status: None,
            sharing: Sharing::default(),
            privacy: Privacy::default(),
            turned_away: BTreeSet::new(),
            auto_lock: None,
            receipts: false,
            typing: false,
            status_given: HashMap::new(),
            status_keys: HashMap::new(),
            prekeys: PrekeyStore::new(now),
            sessions: SessionStore::default(),
            group_keys: GroupKeyStore::default(),
            held: Held::default(),
            own_keys: HashMap::new(),
            contacts: HashMap::new(),
            groups: HashMap::new(),
            joining: HashMap::new(),
            blocked: BTreeMap::new(),
            history: HashMap::new(),
            drafts: HashMap::new(),
            outbox: VecDeque::new(),
            pending_plain: HashMap::new(),
            pending_envelopes: HashMap::new(),
            pending_group: VecDeque::new(),
            pending_sealed: VecDeque::new(),
            relay: None,
            relay_names: RelayNames::default(),
            seen: Seen::default(),
            next_req: 1,
            voice: VoiceSettings::default(),
            loudness: Loudness::default(),
            push_to_talk: PushToTalk::default(),
            background: None,
            updates: true,
            graphics_card: true,
            screen_sound: true,
            link_previews: true,
            file_scan: false,
            appearance: Appearance::default(),
            proxy: ProxySettings::default(),
            picker: PickerSettings::default(),
            preferences: Preferences::default(),
            last_there: 0,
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
            backups: Backups::new(now),
            bot: None,
            bots: HashMap::new(),
            devices_kept: None,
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
        let mut last = self.history_max();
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
            passes: self.passes.clone(),
            display_name: self.display_name.clone(),
            picture: self.picture.clone(),
            status: self.status.clone(),
            sharing: self.sharing,
            privacy: self.privacy,
            receipts: self.receipts,
            typing: self.typing,
            contacts: self.contacts.clone(),
            groups: self.groups.clone(),
            blocked: self.blocked.clone(),
            files: files.map(|(id, f)| (*id, f.clone())).collect(),
            history,
            seen: self.seen.clone(),
            in_voice: self.in_voice.clone(),
            bots: self.bots.clone(),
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
            passes: c.passes,
            left_out: HashMap::new(),
            strangers: VecDeque::new(),
            pass: random(),
            pass_told: HashSet::new(),
            display_name: c.display_name,
            picture: c.picture,
            status: c.status,
            sharing: c.sharing,
            privacy: c.privacy,
            turned_away: BTreeSet::new(),
            receipts: c.receipts,
            typing: c.typing,
            contacts: c.contacts,
            groups: c.groups,
            blocked: c.blocked,
            history: history.collect(),
            files: c.files,
            seen: c.seen,
            in_voice: c.in_voice,
            bots: c.bots,
            bot: None,
            held: Held::default(),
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

    /// A copy to open elsewhere or later, sealed with `key`. This
    /// profile lives on, so the copy has none of what may serve only once:
    /// the keys that encrypt what we send, and tokens. Nor the proxy, which is
    /// that of this network.
    pub fn backup(&self, key: &BackupKey, now: u64) -> Result<Vec<u8>> {
        let mut copy = Self {
            tokens: Arc::default(),
            proxy: ProxySettings::default(),
            // a folder of this machine
            preferences: Preferences {
                downloads: None,
                ..self.preferences.clone()
            },
            last_there: 0,
            restored: true,
            // they may have had another since
            pass: random(),
            pass_told: HashSet::new(),
            status_given: HashMap::new(),
            // those who are there by then say so
            in_voice: HashMap::new(),
            entered: None,
            uploads: HashMap::new(),
            saves: HashMap::new(),
            backups: Backups::made(now),
            ..self.clone()
        };
        copy.sessions.stop_sending();
        copy.own_keys.clear();
        // a single file, with the messages and no pages
        let copy = postcard::to_allocvec(&(Pages::default(), &copy))?;
        Ok(key.sealer().seal(copy))
    }

    /// A backup was just opened: it has nothing that belongs to a machine or
    /// that goes on by itself, whoever wrote the file. A copy that says
    /// otherwise would save a file where it chooses, or send one.
    pub fn start_as_a_backup(&mut self) {
        self.tokens = Arc::default();
        self.proxy = ProxySettings::default();
        self.preferences.downloads = None;
        self.in_voice.clear();
        self.entered = None;
        self.uploads.clear();
        self.saves.clear();
        self.backups.daily = None;
        // the relay may have a later list than the one of the backup
        self.devices_kept = None;
        self.restored = true;
    }

    /// Whether the user took `id` as a contact.
    pub fn trusts(&self, id: &IdentityKey) -> bool {
        self.contacts.get(id).is_some_and(|c| c.accepted)
    }

    /// Whether a group that `id` adds us to is accepted at once.
    pub fn takes_groups_of(&self, id: &IdentityKey) -> bool {
        let theirs = |g: &&Group| g.accepted && g.by == *id;
        self.privacy.groups == Inviters::Contacts
            && self.trusts(id)
            && self.groups.values().filter(theirs).count() < GROUPS_OF_CONTACT
    }

    /// Whether a call from `id` rings.
    pub fn rings_for(&self, id: &IdentityKey) -> bool {
        let chosen = |c: &Contact| c.calls || self.privacy.calls == Callers::Contacts;
        self.contacts
            .get(id)
            .is_some_and(|c| c.accepted && chosen(c))
    }

    /// Whether the user chose not to get this from `from`: a request, or a
    /// new group.
    pub fn turns_away(&self, from: &IdentityKey, content: &DirectContent) -> bool {
        use DirectContent::*;
        match content {
            GroupState(s) => {
                let new = !self.groups.contains_key(&s.id) && !self.asked_to_join(&s.id, from);
                let may = self.privacy.requests || self.trusts(from);
                let taken = may && self.privacy.groups != Inviters::Nobody;
                new && s.invites(from, &self.me) && !taken
            }
            Message(_) | Forwarded(_) | Profile { .. } => {
                !self.privacy.requests && !self.contacts.contains_key(from)
            }
            _ => false,
        }
    }

    /// Whether `from` is an administrator whom we asked to let us in `group`.
    pub fn asked_to_join(&self, group: &GroupId, from: &IdentityKey) -> bool {
        self.joining.get(group).is_some_and(|a| a.contains(from))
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
            GroupLeave { .. }
            | NotJoining { .. }
            | SenderKey(_)
            | VoicePresence { .. }
            | GroupChanged(_)
            | WhichGroup { .. }
            | Expel { .. } => false,
            GroupState(s) if self.groups.contains_key(&s.id) => false,
            GroupState(s) if self.asked_to_join(&s.id, from) => false,
            GroupState(_) => {
                blocked || !self.takes_groups_of(from) && self.requests() >= REQUESTS_MAX
            }
            Message(_) | Forwarded(_) | Profile { .. } => {
                blocked || !self.contacts.contains_key(from) && self.requests() >= REQUESTS_MAX
            }
            _ => blocked,
        }
    }

    /// Keep an envelope that none of our groups opened, dropping the oldest
    /// past [`PENDING_SEALED_MAX`] envelopes or [`PENDING_SEALED_BYTES`].
    /// Whether all are still there.
    pub fn keep_sealed(&mut self, p: PendingSealed) -> bool {
        let q = &mut self.pending_sealed;
        q.push_back(p);
        let (mut bytes, before) = (q.iter().map(|p| p.payload.len()).sum::<usize>(), q.len());
        while q.len() > PENDING_SEALED_MAX || bytes > PENDING_SEALED_BYTES {
            let Some(old) = q.pop_front() else { break };
            bytes -= old.payload.len();
        }
        q.len() == before
    }

    /// Keep a message of a group until the key of its sender arrives. Past
    /// the limits, the oldest of who has the most bytes there goes: the groups
    /// of those that did.
    pub fn keep_for_later(&mut self, p: PendingGroup) -> Vec<GroupId> {
        let mut gone = Vec::new();
        let q = &mut self.pending_group;
        q.push_back(p);
        let size = |p: &PendingGroup| p.msg.message.ciphertext.len();
        while q.len() > PENDING_GROUP_MAX || q.iter().map(size).sum::<usize>() > PENDING_GROUP_BYTES
        {
            let mut by_sender: BTreeMap<_, usize> = BTreeMap::new();
            for p in &*q {
                *by_sender.entry(p.msg.message.sender).or_default() += size(p) + 1;
            }
            let most = by_sender.into_iter().max_by_key(|(_, bytes)| *bytes);
            let first = q
                .iter()
                .position(|p| Some(p.msg.message.sender) == most.map(|m| m.0));
            let Some(old) = q.remove(first.unwrap_or(0)) else {
                break;
            };
            gone.push(old.msg.message.group);
        }
        gone
    }

    /// The message inside a group envelope, if one of our groups sealed it
    /// (found by its hint) and it is a message of that group.
    pub fn open_group(&self, payload: &[u8]) -> Option<GroupMessage> {
        self.groups.values().find_map(|gr| {
            let seal = gr
                .secrets()
                .map(SharedSeal::group)
                .find(|seal| seal.matches(payload))?;
            let inner = seal.open(payload).ok()?;
            postcard::from_bytes::<GroupMessage>(&inner)
                .ok()
                .filter(|gm| gr.state.keys().contains(&gm.group))
        })
    }

    /// The group of ours that has sender keys of this name: its own, or those
    /// of a channel that not everyone reads.
    pub fn group_of_key(&self, key: &GroupId) -> Option<GroupId> {
        if self.groups.contains_key(key) {
            return Some(*key);
        }
        let mut groups = self.groups.iter();
        let (g, _) = groups.find(|(_, gr)| gr.state.keys().contains(key))?;
        Some(*g)
    }

    /// Forget the sender keys of this name, ours and those of the others.
    pub fn forget_keys(&mut self, key: &GroupId) {
        self.own_keys.remove(key);
        self.group_keys.remove_group(key);
    }

    /// Put these messages in the history of `conv`, by their time.
    pub fn insert_past(&mut self, conv: ConvId, past: Vec<MessageView>) {
        self.held = Held::default();
        let h = self.history.remove(&conv).unwrap_or_default();
        let mut all: Vec<_> = past.into_iter().chain(h).collect();
        all.sort_by_key(|m| m.ts);
        self.history.insert(conv, VecDeque::from(all).into());
    }

    /// The kept envelopes that a group of ours now opens, in the order they
    /// arrived, with their relay time. The others stay.
    pub fn take_openable(&mut self) -> Vec<(u64, Tagged)> {
        let mut opened = Vec::new();
        for p in std::mem::take(&mut self.pending_sealed) {
            match self.open_group(&p.payload) {
                Some(message) => {
                    let tag = p.tag;
                    opened.push((p.ts, Tagged { message, tag }));
                }
                None => self.pending_sealed.push_back(p),
            }
        }
        opened
    }

    /// Whether a message with this id came before: one of the last seen, or
    /// one that a conversation still holds, however old. An id names one
    /// message for good, whoever sends it again and wherever.
    pub fn known(&self, id: &MsgId) -> bool {
        seen::contains(&self.seen, id) || self.held.has(id, &self.history)
    }

    /// Returns false if the message id was already seen (dedup).
    pub fn mark_seen(&mut self, id: MsgId) -> bool {
        seen::mark(&mut self.seen, id)
    }

    /// Whether the user has yet to accept `conv`.
    fn is_request(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| !c.accepted),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| !g.accepted),
        }
    }

    /// The messages that a conversation keeps.
    pub fn history_max(&self) -> usize {
        match self.bot {
            // it answers what is new, in many groups
            Some(_) => HISTORY_OF_BOT,
            None => self.preferences.history as usize,
        }
    }

    /// Forget what goes beyond [`Self::history_max`], but what is pinned: the conversations that
    /// lost something.
    pub fn trim_history(&mut self) -> Vec<ConvId> {
        let max = self.history_max();
        let mut trimmed = Vec::new();
        for (conv, h) in self.history.iter_mut().filter(|(_, h)| h.len() > max) {
            while h.len() > max
                && let Some(old) = h.remove(first_to_go(h))
            {
                self.files.remove(&old.id);
            }
            trimmed.push(*conv);
        }
        trimmed
    }

    /// Keeps the last [`Self::history_max`] messages, fewer of a request, and
    /// those pinned; older ones take their file with them.
    pub fn push_history(&mut self, m: MessageView) {
        let max = match self.is_request(&m.conv) {
            true => HISTORY_OF_REQUEST,
            false => self.history_max(),
        };
        let (from, group) = (m.from, matches!(m.conv, ConvId::Group(_)));
        self.held.add(m.id);
        let h = self.history.entry(m.conv).or_default();
        h.push_back(m);
        // one in, at most one out
        if h.len() <= max {
            return;
        }
        let theirs = h.iter().filter(|m| m.from == from).count();
        let out = match group && theirs * 100 > max * SHARE_OF_MEMBER {
            true => h.iter().position(|m| m.from == from),
            false => Some(0),
        };
        let out = match out {
            Some(0) => Some(first_to_go(h)),
            out => out,
        };
        if let Some(old) = out.and_then(|i| h.remove(i)) {
            self.files.remove(&old.id);
        }
    }

    /// Forgets a conversation, and the files of its messages.
    pub fn forget(&mut self, conv: &ConvId) {
        self.left_out.remove(conv);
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
            r => {
                if r.as_ref().is_none_or(|r| r.addr != addr) {
                    self.relay_names = RelayNames::default();
                }
                *r = Some(Relay { addr, pins });
            }
        }
        Ok(self.relay.as_ref().expect("just set"))
    }

    /// Start on the relay that the app was given. In a browser it comes from
    /// the address of the page, which anyone can write in a link: it is for
    /// a profile that has no relay yet, and never moves one. It can still
    /// bring the new certificates of the same relay, after a long absence.
    pub fn start_on(&mut self, addr: &str, from_a_page: bool) -> anyhow::Result<()> {
        let (given, _) = crate::net::parse_server(addr)?;
        if !from_a_page || self.relay.as_ref().is_none_or(|r| r.addr == given) {
            self.use_relay(addr)?;
        }
        Ok(())
    }

    /// A request id. They stay below 2^31: transfers use the upper half.
    pub fn alloc_req(&mut self) -> u32 {
        let r = self.next_req.clamp(1, 0x7fff_ffff);
        self.next_req = if r == 0x7fff_ffff { 1 } else { r + 1 };
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_that_are_held_do_not_grow_without_end() {
        let (mut held, none) = (Held::default(), HashMap::new());
        let id = |n: u128| n.to_be_bytes();
        assert!(!held.has(&id(0), &none));
        (0..10_000).for_each(|n| held.add(id(n)));
        assert!(held.has(&id(0), &none));
        held.add(id(10_000));
        assert!(!held.has(&id(0), &none), "made again");
    }
}
