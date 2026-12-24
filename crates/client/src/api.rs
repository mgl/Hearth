//! Public API between the client core and any UI.

use crate::group::Person;
use hearth_crypto::sender_key::GroupId;
use hearth_crypto::{identity_to_string, parse_identity};
use hearth_proto::IdentityKey;
use hearth_video::Source;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub type MsgId = [u8; 16];

/// Largest file that can be sent.
pub const MAX_FILE: u64 = hearth_crypto::file::MAX_FILE;

/// The loudest someone can be made in calls, in percent.
pub const MAX_VOLUME: u8 = 200;

/// Messages of each conversation in a [`Snapshot`].
pub const SNAPSHOT_HISTORY: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConvId {
    Direct(IdentityKey),
    Group(GroupId),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    /// Relay to use instead of the one saved in the profile (and saved in its
    /// place): `host:port`, optionally followed by `#<sha256 cert fingerprint
    /// hex>` to pin it (otherwise trust on first use). Without either, the
    /// client stays offline until [`Command::SetRelay`].
    pub server: Option<String>,
    pub data_dir: PathBuf,
    /// Optional passphrase for at-rest encryption (Argon2id). Without it a random
    /// key file stored next to the state is used.
    pub passphrase: Option<String>,
    /// Enable audio devices (disable for headless tests).
    pub audio: bool,
}

impl ClientConfig {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn default_data_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("hearth")
    }
}

/// The relay a profile uses, and the certificate hashes it accepts from it:
/// given with the address, or else learned on first use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    pub addr: String,
    pub pins: Vec<[u8; 32]>,
}

/// `host:port#pin,pin`, as [`Command::SetRelay`] takes it.
impl std::fmt::Display for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pins: Vec<String> = self.pins.iter().map(|p| hex(p)).collect();
        match pins.is_empty() {
            true => f.write_str(&self.addr),
            false => write!(f, "{}#{}", self.addr, pins.join(",")),
        }
    }
}

/// What a friend needs to reach you, shared as a link:
/// `hearth://add/<ID>?relay=<host:port>&pin=<hex>&name=<name>`. Pasted in
/// the app, it adds the contact and, for a profile without a relay yet,
/// joins theirs ([`Command::AcceptInvite`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub id: IdentityKey,
    pub name: String,
    pub relay: Option<Relay>,
}

impl Invite {
    const PREFIX: &str = "hearth://add/";

    pub fn link(&self) -> String {
        let mut q = Query::new(Self::PREFIX, &identity_to_string(&self.id));
        q.relay(self.relay.as_ref());
        q.name(&self.name);
        q.link
    }

    /// An invite link, or a bare ID (an invite without a relay or a name).
    pub fn parse(s: &str) -> Option<Invite> {
        let s = s.trim();
        let Some(rest) = s.strip_prefix(Self::PREFIX) else {
            return parse_identity(s).map(|id| Invite {
                id,
                name: String::new(),
                relay: None,
            });
        };
        let (id, params) = Params::parse(rest)?;
        Some(Invite {
            id: parse_identity(id)?,
            name: params.name,
            relay: params.relay,
        })
    }
}

/// What it takes to join a group, shared as a link:
/// `hearth://join/<group>/<secret>?admin=<ID>&relay=…&pin=…&name=…`. The
/// administrators it names are asked ([`Command::JoinGroup`]), and any of
/// them lets in whoever has the secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInvite {
    pub group: GroupId,
    pub link: [u8; 16],
    pub name: String,
    pub admins: Vec<IdentityKey>,
    pub relay: Option<Relay>,
}

impl GroupInvite {
    const PREFIX: &str = "hearth://join/";
    /// Administrators named in a link: enough for one to be online, and few
    /// enough for the link to stay short.
    pub const ADMINS: usize = 3;

    pub fn link(&self) -> String {
        let path = format!("{}/{}", hex(&self.group), hex(&self.link));
        let mut q = Query::new(Self::PREFIX, &path);
        for a in self.admins.iter().take(Self::ADMINS) {
            q.param("admin", &identity_to_string(a));
        }
        q.relay(self.relay.as_ref());
        q.name(&self.name);
        q.link
    }

    pub fn parse(s: &str) -> Option<GroupInvite> {
        let (path, params) = Params::parse(s.trim().strip_prefix(Self::PREFIX)?)?;
        let (group, link) = path.split_once('/')?;
        if !(1..=Self::ADMINS).contains(&params.admins.len()) {
            return None;
        }
        Some(GroupInvite {
            group: unhex(group)?,
            link: unhex(link)?,
            name: params.name,
            admins: params.admins,
            relay: params.relay,
        })
    }
}

/// Any link that Hearth opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Contact(Invite),
    Group(GroupInvite),
}

impl Link {
    pub fn parse(s: &str) -> Option<Link> {
        let contact = || Invite::parse(s).map(Link::Contact);
        GroupInvite::parse(s).map(Link::Group).or_else(contact)
    }

    pub fn open(self) -> Command {
        match self {
            Link::Contact(i) => Command::AcceptInvite(i),
            Link::Group(i) => Command::JoinGroup(i),
        }
    }
}

/// A link being written.
struct Query {
    link: String,
    sep: char,
}

impl Query {
    fn new(prefix: &str, path: &str) -> Self {
        let link = format!("{prefix}{path}");
        Self { link, sep: '?' }
    }

    fn param(&mut self, key: &str, value: &str) {
        self.link.push(self.sep);
        self.link.push_str(key);
        self.link.push('=');
        self.link.push_str(&encode(value));
        self.sep = '&';
    }

    fn relay(&mut self, relay: Option<&Relay>) {
        if let Some(r) = relay {
            self.param("relay", &r.addr);
            for p in &r.pins {
                self.param("pin", &hex(p));
            }
        }
    }

    fn name(&mut self, name: &str) {
        if !name.is_empty() {
            self.param("name", name);
        }
    }
}

/// What follows the `?` of a link.
struct Params {
    name: String,
    relay: Option<Relay>,
    admins: Vec<IdentityKey>,
}

impl Params {
    /// The path of a link without its prefix, and its parameters.
    fn parse(rest: &str) -> Option<(&str, Params)> {
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (mut name, mut addr) = (String::new(), None);
        let (mut pins, mut admins) = (Vec::new(), Vec::new());
        for (k, v) in query.split('&').filter_map(|kv| kv.split_once('=')) {
            let v = decode(v)?;
            match k {
                "name" => name = v,
                "relay" => addr = Some(v),
                "pin" => pins.push(v),
                "admin" => admins.push(parse_identity(&v)?),
                _ => {}
            }
        }
        let relay = match addr {
            Some(a) => {
                let (addr, pins) =
                    crate::net::parse_server(&format!("{a}#{}", pins.join(","))).ok()?;
                Some(Relay { addr, pins })
            }
            None if pins.is_empty() => None,
            None => return None,
        };
        let params = Params {
            name,
            relay,
            admins,
        };
        Some((path, params))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u128::from_str_radix(s, 16).ok()?;
    Some(n.to_be_bytes())
}

/// Percent-encodes all but the URL's unreserved characters.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

/// A passphrase on its way to the client: kept out of logs, wiped when
/// dropped.
#[derive(Clone, Serialize, Deserialize)]
pub struct Passphrase(pub String);

impl std::fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Passphrase(…)")
    }
}

impl Drop for Passphrase {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    SetDisplayName(String),
    /// Our picture, made by [`crate::make_picture`], for our contacts and
    /// the members of our groups.
    SetPicture(Option<Vec<u8>>),
    /// Protect the profile with a passphrase, asked for at each start, or
    /// with `None` (or an empty one) keep its key in a file beside it, as a
    /// new profile does. Answered by [`Event::Passphrase`].
    SetPassphrase(Option<Passphrase>),
    /// Make a copy of the profile that only this passphrase opens, answered
    /// by [`Event::Backup`]. It has the messages, not the files.
    Backup(Passphrase),
    /// Take the profile of a backup in place of this one, which must have no
    /// contact nor group yet. [`Event::Restored`] is then the last event: the
    /// client has stopped, and its profile opens with this passphrase.
    Restore {
        backup: Vec<u8>,
        passphrase: Passphrase,
    },
    /// Show a code that adds a device to this identity, for ten minutes.
    /// Main device only. How it goes: [`Event::Linking`].
    LinkDevice,
    /// Take the device that asked ([`LinkStep::Confirm`]).
    ConfirmDevice,
    /// Stop adding a device, or joining an identity.
    CancelLinking,
    /// Become a device of the identity whose main device shows `code`, under
    /// this name. The profile must be new and use the same relay.
    /// [`Event::Restored`] is the last event: the client has stopped, and the
    /// profile opens as that person's.
    JoinIdentity {
        code: String,
        name: String,
    },
    /// Take a device off this identity: it gets nothing more, and keeps what
    /// it has. Main device only.
    RemoveDevice(IdentityKey),
    /// Use another relay (same format as [`ClientConfig::server`]), saved in
    /// the profile: answered by [`Event::Relay`], or [`Event::Error`] for an
    /// address that does not parse.
    SetRelay(String),
    /// Add the contact an invite names and, for a profile without a relay,
    /// use theirs. With another relay than theirs, the contact is added and
    /// an [`Event::Error`] says that they cannot be reached from it.
    AcceptInvite(Invite),
    AddContact {
        id: IdentityKey,
        name: String,
    },
    RenameContact {
        id: IdentityKey,
        name: String,
    },
    /// Forget a contact and the conversation with them: also how to refuse
    /// a stranger, who may ask again.
    RemoveContact(IdentityKey),
    /// Take a stranger as a contact, or join the group they invited us to
    /// ([`Command::LeaveGroup`] refuses it).
    Accept(ConvId),
    /// Remove someone and hear nothing more from them: messages, calls,
    /// invitations, nor what they say in our groups. They are not told.
    /// Adding them as a contact unblocks them.
    Block(IdentityKey),
    Unblock(IdentityKey),
    /// `channel` is used for group conversations (defaults to the first channel).
    SendText {
        conv: ConvId,
        channel: Option<String>,
        body: String,
        /// The message this one answers.
        reply: Option<MsgId>,
    },
    /// Change the text of a message we sent, or the caption of its file.
    EditMessage {
        conv: ConvId,
        id: MsgId,
        body: String,
    },
    /// Delete a message: everywhere if we sent it, else only here. Those who
    /// have read it may have kept a copy.
    DeleteMessage {
        conv: ConvId,
        id: MsgId,
    },
    /// Add a reaction to a message, or take ours back.
    React {
        conv: ConvId,
        id: MsgId,
        emoji: String,
        on: bool,
    },
    /// Look for messages, here and nowhere else: answered by
    /// [`Event::Found`].
    Search(String),
    /// The whole of a conversation, of which [`Snapshot`] only has the last
    /// [`SNAPSHOT_HISTORY`] messages: answered by [`Event::History`].
    LoadHistory(ConvId),
    /// Send a file (at most [`MAX_FILE`] bytes) with an optional caption.
    /// Progress comes as [`Event::Transfer`].
    SendFile {
        conv: ConvId,
        channel: Option<String>,
        name: String,
        data: Vec<u8>,
        caption: String,
        reply: Option<MsgId>,
    },
    /// Record a voice message for a conversation (not during a call):
    /// [`Event::Recording`] tells how long it is so far.
    RecordVoice {
        conv: ConvId,
        channel: Option<String>,
    },
    /// Stop recording: send the message, or drop it.
    StopRecording {
        send: bool,
    },
    /// Send a recorded voice message (an Ogg Opus file from
    /// `hearth_voice::note`).
    SendVoice {
        conv: ConvId,
        channel: Option<String>,
        data: Vec<u8>,
        duration_ms: u32,
    },
    /// Play a voice message (downloading it first if needed):
    /// [`Event::Playing`] follows it.
    PlayVoice {
        conv: ConvId,
        id: MsgId,
    },
    StopVoice,
    /// The content of a message's file: answered by [`Event::File`], or
    /// [`Event::FileFailed`]; [`Event::Transfer`] while it downloads.
    FetchFile {
        conv: ConvId,
        id: MsgId,
    },
    CreateGroup {
        name: String,
        members: Vec<IdentityKey>,
    },
    /// Only its administrators change a group: its name, members, channels.
    RenameGroup {
        group: GroupId,
        name: String,
    },
    /// Its picture, made by [`crate::make_picture`].
    SetGroupPicture {
        group: GroupId,
        picture: Option<Vec<u8>>,
    },
    /// Give the group an invite link, in place of the one it had if any, or
    /// take it back: whoever has the link joins the group.
    SetGroupLink {
        group: GroupId,
        on: bool,
    },
    /// Ask to join a group, with its link; [`Event::Group`] comes once one of
    /// its administrators is online. The relay goes as for
    /// [`Command::AcceptInvite`].
    JoinGroup(GroupInvite),
    AddGroupMembers {
        group: GroupId,
        members: Vec<IdentityKey>,
    },
    RemoveGroupMember {
        group: GroupId,
        member: IdentityKey,
    },
    /// Make `member` an administrator, or no longer one: only of those named
    /// after us, or ourselves if there is another. The last one who leaves
    /// names the next member.
    SetGroupAdmin {
        group: GroupId,
        member: IdentityKey,
        admin: bool,
    },
    AddChannel {
        group: GroupId,
        name: String,
    },
    /// Remove a channel and its messages, for everyone; a group keeps one.
    RemoveChannel {
        group: GroupId,
        name: String,
    },
    LeaveGroup(GroupId),
    MarkRead(ConvId),
    /// Whether a conversation's messages raise no [`Event::Alert`], but those
    /// of a group that name us; they are still counted as unread, and its
    /// calls still ring.
    MuteConv {
        conv: ConvId,
        muted: bool,
    },
    /// Whether a conversation comes before the others.
    PinConv {
        conv: ConvId,
        pinned: bool,
    },
    /// Have the messages of a conversation disappear this many seconds after
    /// each device gets them: those sent from now on, by anyone in it. In a
    /// group, only its administrators choose.
    SetLifetime {
        conv: ConvId,
        secs: Option<u32>,
    },
    /// Forget the messages of a conversation and their files, here and
    /// nowhere else: answered by [`Event::HistoryCleared`].
    ClearHistory(ConvId),
    SetAlerts(AlertSettings),
    /// 1:1 call (rings the peer).
    StartCall(IdentityKey),
    AcceptCall(CallId),
    DeclineCall(CallId),
    /// Join the persistent voice channel of a group.
    JoinVoice(GroupId),
    LeaveCall,
    SetMuted(bool),
    SetDeafened(bool),
    /// How loud someone is in calls, up to [`MAX_VOLUME`]: 100 as they are
    /// sent.
    SetVolume {
        id: IdentityKey,
        percent: u8,
    },
    /// Microphone processing; applies at once, including to a call in
    /// progress, and is saved with the profile.
    SetVoiceSettings(VoiceSettings),
    /// Whether the microphone is heard only while a key is held, saved with
    /// the profile.
    SetPushToTalk(PushToTalk),
    /// The key of [`Command::SetPushToTalk`] is pressed or released.
    Talk(bool),
    /// Whether the desktop app looks for updates (`update`), saved with the
    /// profile.
    SetUpdates(bool),
    /// Enumerate microphones and speakers; answered by [`Event::AudioDevices`].
    ListAudioDevices,
    /// Microphone and speakers to use; applies at once, including to a call
    /// in progress, and is saved with the profile.
    SetAudioDevices(DeviceChoice),
    /// Show our camera to the call ([`DeviceChoice::camera`]), or no longer.
    ShowCamera(bool),
    /// Show the call a screen or a window, or no longer.
    ShowScreen(Option<ScreenChoice>),
    /// Answered by [`Event::Cameras`].
    ListCameras,
    /// What can be shown, answered by [`Event::Screens`]. Nothing where
    /// [`SYSTEM_PICKS_SCREEN`].
    ListScreens,
    Shutdown,
}

/// The system asks what to show in a dialog of its own (Linux desktops,
/// browsers): use [`ScreenChoice::Ask`]. Elsewhere, choose from
/// [`Event::Screens`].
pub const SYSTEM_PICKS_SCREEN: bool = cfg!(any(target_os = "linux", target_arch = "wasm32"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenChoice {
    /// What the user picks in the system's dialog, or the main screen where
    /// there is none.
    Ask,
    /// [`ScreenView::id`].
    This(String),
}

/// A screen or a window that can be shown in a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenView {
    pub id: String,
    pub name: String,
    pub window: bool,
}

/// A video that someone shows in the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoView {
    pub who: IdentityKey,
    pub source: Source,
    /// Nothing new gets here for now: the link is too weak for video.
    pub stalled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConnState {
    Connecting {
        attempt: u32,
    },
    /// `tcp`: the network blocks UDP, the relay is reached over TCP (calls
    /// work, with more latency when the path is lossy).
    Connected {
        rtt_ms: u32,
        tcp: bool,
    },
    Offline {
        /// `None`: only when asked, since the identity is in use on another
        /// device, which would be cut off in turn.
        retry_in_ms: Option<u64>,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactView {
    pub id: IdentityKey,
    pub name: String,
    /// Name the peer announced for itself (untrusted, display only).
    pub announced_name: Option<String>,
    /// Once we know them.
    pub picture: Option<Arc<Vec<u8>>>,
    /// Added explicitly by the user (vs. someone who messaged us first).
    pub accepted: bool,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    /// Seconds after which its new messages disappear.
    pub lifetime: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupView {
    pub id: GroupId,
    pub name: String,
    pub picture: Option<Arc<Vec<u8>>>,
    /// Those who may change it, from the first named to the last: none
    /// overrules those before them.
    pub admins: Vec<IdentityKey>,
    /// Who told us of it.
    pub by: IdentityKey,
    /// What its invite link has to show, if it has one ([`GroupInvite`]).
    pub link: Option<[u8; 16]>,
    /// What its members say of themselves (untrusted, display only).
    pub people: Vec<(IdentityKey, Person)>,
    /// False for a stranger's invitation until the user takes it.
    pub accepted: bool,
    pub members: Vec<IdentityKey>,
    pub channels: Vec<String>,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    /// Seconds after which its new messages disappear.
    pub lifetime: Option<u32>,
    /// Members currently in the group's voice channel (as announced, E2E).
    pub voice: Vec<IdentityKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageView {
    pub id: MsgId,
    pub conv: ConvId,
    pub channel: Option<String>,
    pub from: IdentityKey,
    /// The text, or a file's caption.
    pub body: String,
    pub ts: u64,
    pub outgoing: bool,
    pub status: MessageStatus,
    pub attachment: Option<AttachmentView>,
    /// The message it answers, which may no longer be there.
    pub reply: Option<MsgId>,
    pub edited: bool,
    /// Each reaction and who had it, oldest first.
    pub reactions: Vec<(String, Vec<IdentityKey>)>,
    /// When it disappears, in the same unit as `ts`.
    pub expires: Option<u64>,
    /// Not a message but a call, and how it went.
    pub call: Option<CallEnd>,
}

impl MessageView {
    /// Whether it counts as unread until seen.
    pub fn is_news(&self) -> bool {
        !self.outgoing && matches!(self.call, None | Some(CallEnd::Missed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallEnd {
    /// Nobody answered.
    Missed,
    Declined,
    Ended {
        secs: u32,
    },
}

/// A file sent with a message. Its content comes with [`Event::File`], after
/// [`Command::FetchFile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentView {
    pub name: String,
    /// Media type, e.g. `image/png`; `application/octet-stream` when unknown.
    pub mime: String,
    /// Bytes.
    pub size: u64,
    /// Width and height in pixels, for images.
    pub dims: Option<(u32, u32)>,
    /// Length of a voice message.
    pub duration_ms: Option<u32>,
}

impl AttachmentView {
    /// A voice message, played in the conversation.
    pub fn is_voice(&self) -> bool {
        self.mime == "audio/ogg" && self.duration_ms.is_some()
    }

    /// An image the UI can show inline.
    pub fn is_image(&self) -> bool {
        matches!(
            self.mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        ) && self.dims.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageStatus {
    /// Encrypted locally, waiting for the network / the peer's keys (or,
    /// for a file, still uploading).
    Pending,
    /// Accepted by the relay.
    Sent,
    Received,
    /// Could not be sent (a file whose upload failed).
    Failed,
}

/// A call, known to those invited only: its room and the names its members go
/// by there come from it.
pub type CallId = [u8; 32];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CallPhase {
    /// We are ringing a peer.
    Outgoing,
    Active,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallView {
    pub id: CallId,
    pub conv: ConvId,
    pub phase: CallPhase,
    /// Participants with verified media keys (excluding ourselves).
    pub participants: Vec<IdentityKey>,
    pub muted: bool,
    pub deafened: bool,
    pub audio_error: Option<String>,
    /// We show our camera, or are about to.
    pub camera: bool,
    /// We show a screen, or are about to (the system may be asking which).
    pub screen: bool,
    /// What the others show. The pictures come through
    /// [`crate::ClientHandle::pictures`].
    pub videos: Vec<VideoView>,
}

/// How the current call is doing, about once a second while it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CallQuality {
    /// What we send: Opus bitrate (b/s) and packet duration (ms).
    pub bitrate: u32,
    pub packet_ms: u32,
    /// Round trip to the relay.
    pub rtt_ms: Option<u32>,
    /// Loss of the audio we receive, before repair, percent.
    pub loss_pct: u32,
    /// Audio we had to conceal over the last second (lost and not rebuilt
    /// by FEC or DRED), percent of a stream.
    pub concealed_pct: u32,
    /// Queue on our own downlink (measured from the relay's timestamps).
    pub downlink_queue_ms: u32,
    /// The relay lowered our rate for a listener whose downlink is congested.
    pub capped: bool,
    /// Video we send (b/s): 0 without one, or without the room for it.
    pub video_bps: u32,
}

/// [`CallQuality`] in three steps, for an indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QualityGrade {
    Good,
    Fair,
    Poor,
}

impl CallQuality {
    pub fn grade(&self) -> QualityGrade {
        let rtt = self.rtt_ms.unwrap_or(0);
        if rtt > 500
            || self.loss_pct > 15
            || self.concealed_pct > 10
            || self.downlink_queue_ms > 300
        {
            QualityGrade::Poor
        } else if rtt > 250
            || self.loss_pct > 5
            || self.concealed_pct > 3
            || self.downlink_queue_ms > 100
            || self.bitrate < 20_000
        {
            QualityGrade::Fair
        } else {
            QualityGrade::Good
        }
    }
}

/// Microphone processing. On the desktop: AEC3 echo cancellation,
/// DeepFilterNet3 neural noise suppression and AGC2 gain control; in the
/// browser, Chromium's equivalents. All on by default; turning one off suits
/// a headset (echo), music (noise) or a studio microphone (gain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceSettings {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub auto_gain: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            auto_gain: true,
        }
    }
}

/// The microphone is heard only while a key is held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushToTalk {
    pub on: bool,
    /// The key, as the UI writes it.
    pub key: String,
}

impl Default for PushToTalk {
    fn default() -> Self {
        Self {
            on: false,
            key: "f8".into(),
        }
    }
}

impl VoiceSettings {
    pub fn to_bits(self) -> u8 {
        self.echo_cancellation as u8
            | (self.noise_suppression as u8) << 1
            | (self.auto_gain as u8) << 2
    }
    pub fn from_bits(b: u8) -> Self {
        Self {
            echo_cancellation: b & 1 != 0,
            noise_suppression: b & 2 != 0,
            auto_gain: b & 4 != 0,
        }
    }
}

/// How the user is told of what happens while they look elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSettings {
    /// No alert, and calls do not ring.
    pub do_not_disturb: bool,
    /// Alerts show the text of messages.
    pub preview: bool,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            do_not_disturb: false,
            preview: true,
        }
    }
}

/// Something to tell a user who is not looking at the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub conv: ConvId,
    /// Where the message is, in a group.
    pub channel: Option<String>,
    /// Who, and in which group.
    pub title: String,
    pub body: String,
}

/// A sound device, or a camera. `id` is stable across restarts where the platform allows
/// (cpal device id on the desktop, `deviceId` in the browser); `name` is shown
/// to the user and also used to find the device again if its id changed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

/// The devices chosen by the user; `None` follows the system default (for a
/// camera, the first one).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceChoice {
    pub input: Option<AudioDevice>,
    pub output: Option<AudioDevice>,
    pub camera: Option<AudioDevice>,
}

/// One of our devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceView {
    pub key: IdentityKey,
    /// Empty for one that was given none.
    pub name: String,
    /// It adds and removes the others.
    pub main: bool,
    /// The one we are on.
    pub this: bool,
}

/// How adding a device goes, on both of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkStep {
    /// It is over, or was stopped.
    Idle,
    /// Main device: the code to type on the new one.
    Code(String),
    /// Main device: this one typed it, and waits for our answer.
    Confirm { name: String },
    /// New device: waiting for the main one.
    Waiting,
    /// The profile is being copied.
    Copying,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub me: IdentityKey,
    /// The main one first.
    pub own_devices: Vec<DeviceView>,
    /// The main device took this one off the list: it is offline for good.
    pub removed: bool,
    pub display_name: String,
    pub picture: Option<Arc<Vec<u8>>>,
    /// `None` until one is set.
    pub relay: Option<Relay>,
    pub voice: VoiceSettings,
    pub push_to_talk: PushToTalk,
    /// Whether the desktop app looks for updates.
    pub updates: bool,
    pub devices: DeviceChoice,
    pub alerts: AlertSettings,
    /// Those not at 100 % ([`Command::SetVolume`]).
    pub volumes: Vec<(IdentityKey, u8)>,
    /// Whether a passphrase protects the profile.
    pub passphrase: bool,
    pub contacts: Vec<ContactView>,
    pub groups: Vec<GroupView>,
    pub blocked: Vec<(IdentityKey, String)>,
    pub history: Vec<(ConvId, Vec<MessageView>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingView {
    pub conv: ConvId,
    pub ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayingView {
    pub conv: ConvId,
    pub id: MsgId,
    pub ms: u32,
    pub total_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    Ready(Box<Snapshot>),
    Connection(ConnState),
    /// The relay now in use, or the certificate it was pinned to.
    Relay(Relay),
    Profile {
        display_name: String,
        picture: Option<Arc<Vec<u8>>>,
    },
    /// Whether a passphrase now protects the profile (it is saved with it).
    Passphrase(bool),
    /// A copy of the profile, to keep in a file.
    Backup(Vec<u8>),
    /// The profile of a backup, or that of our main device, has taken the
    /// place of this one.
    Restored,
    /// All of them, after a change.
    OwnDevices(Vec<DeviceView>),
    Linking(LinkStep),
    /// The main device took this one off the list.
    Removed,
    Contact(ContactView),
    ContactRemoved(IdentityKey),
    /// Everyone blocked and the names they had, after a change.
    Blocked(Vec<(IdentityKey, String)>),
    Group(GroupView),
    GroupRemoved(GroupId),
    Message(MessageView),
    /// A message was edited, or its reactions changed.
    MessageChanged(MessageView),
    MessageDeleted {
        conv: ConvId,
        id: MsgId,
    },
    /// The last messages with every word of `text`, in their body or the name
    /// of their file, latest first.
    Found {
        text: String,
        messages: Vec<MessageView>,
    },
    History {
        conv: ConvId,
        messages: Vec<MessageView>,
    },
    HistoryCleared(ConvId),
    /// A message or a request worth a notification: none for a muted
    /// conversation, and one at a time for each.
    Alert(Alert),
    AlertSettings(AlertSettings),
    MessageStatus {
        conv: ConvId,
        id: MsgId,
        status: MessageStatus,
    },
    IncomingCall {
        call: CallId,
        from: IdentityKey,
    },
    IncomingCallCancelled {
        call: CallId,
    },
    Call(Option<CallView>),
    /// Link quality of the call in progress (see [`CallQuality`]).
    CallQuality(CallQuality),
    /// Smoothed audio levels 0..1 (`None` = local microphone).
    Levels(Vec<(Option<IdentityKey>, f32)>),
    VoiceSettings(VoiceSettings),
    PushToTalk(PushToTalk),
    /// Devices present now, in the platform's order (default device excluded:
    /// "system default" is [`DeviceChoice`]'s `None`).
    AudioDevices {
        inputs: Vec<AudioDevice>,
        outputs: Vec<AudioDevice>,
    },
    DeviceChoice(DeviceChoice),
    /// Cameras present now.
    Cameras(Vec<AudioDevice>),
    Screens(Vec<ScreenView>),
    /// Bytes of a file transferred so far (upload or download).
    Transfer {
        conv: ConvId,
        id: MsgId,
        done: u64,
        total: u64,
    },
    /// The content of a message's file.
    File {
        conv: ConvId,
        id: MsgId,
        data: Vec<u8>,
    },
    /// A file could not be uploaded or downloaded.
    FileFailed {
        conv: ConvId,
        id: MsgId,
        reason: String,
    },
    /// The voice message being recorded, a few times a second; `None` once
    /// it is sent or dropped.
    Recording(Option<RecordingView>),
    /// The voice message being played, a few times a second; `None` when it
    /// ends or stops.
    Playing(Option<PlayingView>),
    Notice(String),
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_link_round_trips() {
        let id = hearth_crypto::Identity::generate().public;
        let full = Invite {
            id,
            name: "Zoé & co/100%".into(),
            relay: Some(Relay {
                addr: "[::1]:7443".into(),
                pins: vec![[0xab; 32], [1; 32]],
            }),
        };
        let relay = full.relay.as_ref().unwrap();
        assert_eq!(
            relay.to_string(),
            format!("[::1]:7443#{},{}", "ab".repeat(32), "01".repeat(32))
        );
        assert_eq!(
            crate::net::parse_server(&relay.to_string()).unwrap(),
            (relay.addr.clone(), relay.pins.clone())
        );
        let link = full.link();
        assert!(link.starts_with("hearth://add/"), "{link}");
        assert!(link.contains("?relay=%5B::1%5D:7443&pin=abab"), "{link}");
        assert!(
            link.ends_with("&name=Zo%C3%A9%20%26%20co%2F100%25"),
            "{link}"
        );
        assert_eq!(Invite::parse(&format!(" {link}\n")), Some(full.clone()));
        let bare = Invite {
            id,
            name: String::new(),
            relay: None,
        };
        assert_eq!(
            bare.link(),
            format!("hearth://add/{}", hearth_crypto::identity_to_string(&id))
        );
        assert_eq!(Invite::parse(&bare.link()), Some(bare.clone()));
        // a bare ID is an invite with nothing else
        assert_eq!(
            Invite::parse(&hearth_crypto::identity_to_string(&id)),
            Some(bare)
        );
        // unknown parameters are ignored, a relay without pins is trusted on first use
        let link = format!(
            "hearth://add/{}?v=2&relay=r.example:7443",
            hearth_crypto::identity_to_string(&id)
        );
        let r = Invite::parse(&link).unwrap().relay.unwrap();
        assert_eq!((r.addr.as_str(), r.pins.len()), ("r.example:7443", 0));
    }

    #[test]
    fn a_broken_invite_is_refused() {
        let id = hearth_crypto::identity_to_string(&hearth_crypto::Identity::generate().public);
        for bad in [
            format!("hearth://add/{id}?relay=host:1%0D/%0D"),
            format!("hearth://add/{id}?relay=my%20host:1"),
            String::new(),
            "hearth://add/".into(),
            "hearth://add/notanid".into(),
            // `0` is not a base58 digit: `x` could still decode to a key
            format!("{id}0"),
            format!("hearth://add/{id}?name=%E9"),
            format!("hearth://add/{id}?name=%4"),
            format!("hearth://add/{id}?name=%zz"),
            format!("hearth://add/{id}?relay=r:1&pin=abcd"),
            format!("hearth://add/{id}?pin={}", "ab".repeat(32)),
            format!("hearth://add/{id}?relay="),
        ] {
            assert_eq!(Invite::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_group_link_round_trips() {
        let id = || hearth_crypto::Identity::generate().public;
        let full = GroupInvite {
            group: [0xab; 16],
            link: [1; 16],
            name: "Zoé & co".into(),
            admins: vec![id(), id()],
            relay: Some(Relay {
                addr: "r.example:7443".into(),
                pins: vec![[7; 32]],
            }),
        };
        let link = full.link();
        let start = format!(
            "hearth://join/{}/{}?admin=",
            "ab".repeat(16),
            "01".repeat(16)
        );
        assert!(link.starts_with(&start), "{link}");
        assert_eq!(
            GroupInvite::parse(&format!(" {link}\n")),
            Some(full.clone())
        );
        assert_eq!(Link::parse(&link), Some(Link::Group(full.clone())));
        let crowd = GroupInvite {
            admins: (0..9).map(|_| id()).collect(),
            relay: None,
            ..full
        };
        let kept = GroupInvite::parse(&crowd.link()).unwrap().admins;
        assert_eq!(kept, crowd.admins[..GroupInvite::ADMINS]);
        let contact = Invite::parse(&identity_to_string(&kept[0])).unwrap();
        assert_eq!(Link::parse(&contact.link()), Some(Link::Contact(contact)));

        let (g, admin) = ("ab".repeat(16), identity_to_string(&kept[0]));
        for bad in [
            format!("hearth://join/{g}/{g}"),
            format!("hearth://join/{g}?admin={admin}"),
            format!("hearth://join/{g}/{}?admin={admin}", &g[1..]),
            format!("hearth://join/{g}/+{}?admin={admin}", &g[1..]),
            format!("hearth://join/{g}/{g}?admin=nobody"),
            format!(
                "hearth://join/{g}/{g}?{}",
                format!("admin={admin}&").repeat(4)
            ),
            format!("hearth://add/{g}/{g}?admin={admin}"),
        ] {
            assert_eq!(Link::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn call_quality_grades() {
        let good = CallQuality {
            bitrate: 48_000,
            packet_ms: 20,
            rtt_ms: Some(40),
            loss_pct: 0,
            concealed_pct: 0,
            downlink_queue_ms: 0,
            capped: false,
            video_bps: 0,
        };
        assert_eq!(good.grade(), QualityGrade::Good);
        let low_rate = CallQuality {
            bitrate: 12_000,
            packet_ms: 60,
            ..good
        };
        assert_eq!(low_rate.grade(), QualityGrade::Fair);
        let lossy = CallQuality {
            loss_pct: 8,
            ..good
        };
        assert_eq!(lossy.grade(), QualityGrade::Fair);
        let queued = CallQuality {
            downlink_queue_ms: 400,
            ..good
        };
        assert_eq!(queued.grade(), QualityGrade::Poor);
        let far = CallQuality {
            rtt_ms: Some(700),
            ..good
        };
        assert_eq!(far.grade(), QualityGrade::Poor);
    }

    #[test]
    fn call_quality_thresholds_are_inclusive_of_the_better_grade() {
        let good = CallQuality {
            bitrate: 48_000,
            packet_ms: 20,
            rtt_ms: Some(40),
            loss_pct: 0,
            concealed_pct: 0,
            downlink_queue_ms: 0,
            capped: false,
            video_bps: 0,
        };
        type Set = fn(&mut CallQuality, u32);
        let knobs: [(&str, Set, u32, u32); 4] = [
            ("rtt", |q, v| q.rtt_ms = Some(v), 250, 500),
            ("loss", |q, v| q.loss_pct = v, 5, 15),
            ("concealed", |q, v| q.concealed_pct = v, 3, 10),
            ("queue", |q, v| q.downlink_queue_ms = v, 100, 300),
        ];
        for (name, set, fair, poor) in knobs {
            let at = |v| {
                let mut q = good;
                set(&mut q, v);
                q.grade()
            };
            assert_eq!(at(fair), QualityGrade::Good, "{name} {fair}");
            assert_eq!(at(fair + 1), QualityGrade::Fair, "{name} {}", fair + 1);
            assert_eq!(at(poor), QualityGrade::Fair, "{name} {poor}");
            assert_eq!(at(poor + 1), QualityGrade::Poor, "{name} {}", poor + 1);
        }
        let rate = |bitrate| CallQuality { bitrate, ..good }.grade();
        assert_eq!(rate(20_000), QualityGrade::Good);
        assert_eq!(rate(19_999), QualityGrade::Fair);
        // no RTT measured yet is not a bad RTT
        assert_eq!(
            CallQuality {
                rtt_ms: None,
                ..good
            }
            .grade(),
            QualityGrade::Good
        );
    }

    #[test]
    fn attachments_shown_inline_are_images_with_dimensions_and_voice_with_a_length() {
        let view = |mime: &str, dims, duration_ms| AttachmentView {
            name: "f".into(),
            mime: mime.into(),
            size: 1,
            dims,
            duration_ms,
        };
        for mime in [
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/bmp",
        ] {
            assert!(view(mime, Some((1, 1)), None).is_image(), "{mime}");
            assert!(
                !view(mime, None, None).is_image(),
                "{mime} without dimensions"
            );
        }
        assert!(!view("image/svg+xml", Some((1, 1)), None).is_image());
        assert!(view("audio/ogg", None, Some(1000)).is_voice());
        assert!(!view("audio/ogg", None, None).is_voice());
        assert!(!view("audio/mpeg", None, Some(1000)).is_voice());
    }

    #[test]
    fn voice_settings_round_trip_through_their_bits() {
        assert_eq!(VoiceSettings::default().to_bits(), 0b111);
        let only_noise = VoiceSettings {
            echo_cancellation: false,
            noise_suppression: true,
            auto_gain: false,
        };
        assert_eq!(only_noise.to_bits(), 0b010);
        for b in 0..8 {
            assert_eq!(VoiceSettings::from_bits(b).to_bits(), b);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_default_profile_is_a_hearth_folder() {
        assert!(ClientConfig::default_data_dir().ends_with("hearth"));
    }
}
