//! Public API between the client core and any UI.

use hearth_crypto::sender_key::GroupId;
use hearth_proto::{IdentityKey, RoomId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type MsgId = [u8; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConvId {
    Direct(IdentityKey),
    Group(GroupId),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    /// Server address, `host:port`, optionally followed by `#<sha256 cert fingerprint hex>`
    /// to pin it explicitly (otherwise trust-on-first-use).
    pub server: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    SetDisplayName(String),
    AddContact {
        id: IdentityKey,
        name: String,
    },
    RenameContact {
        id: IdentityKey,
        name: String,
    },
    RemoveContact(IdentityKey),
    /// `channel` is used for group conversations (defaults to the first channel).
    SendText {
        conv: ConvId,
        channel: Option<String>,
        body: String,
    },
    CreateGroup {
        name: String,
        members: Vec<IdentityKey>,
    },
    AddGroupMembers {
        group: GroupId,
        members: Vec<IdentityKey>,
    },
    RemoveGroupMember {
        group: GroupId,
        member: IdentityKey,
    },
    AddChannel {
        group: GroupId,
        name: String,
    },
    LeaveGroup(GroupId),
    MarkRead(ConvId),
    /// 1:1 call (rings the peer).
    StartCall(IdentityKey),
    AcceptCall(RoomId),
    DeclineCall(RoomId),
    /// Join the persistent voice channel of a group.
    JoinVoice(GroupId),
    LeaveCall,
    SetMuted(bool),
    SetDeafened(bool),
    /// Microphone processing; applies at once, including to a call in
    /// progress, and is saved with the profile.
    SetVoiceSettings(VoiceSettings),
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConnState {
    Connecting { attempt: u32 },
    Connected { rtt_ms: u32 },
    Offline { retry_in_ms: u64, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactView {
    pub id: IdentityKey,
    pub name: String,
    /// Name the peer announced for itself (untrusted, display only).
    pub announced_name: Option<String>,
    /// Added explicitly by the user (vs. someone who messaged us first).
    pub accepted: bool,
    pub unread: u32,
    pub safety_number: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupView {
    pub id: GroupId,
    pub name: String,
    pub admin: IdentityKey,
    pub members: Vec<IdentityKey>,
    pub channels: Vec<String>,
    pub unread: u32,
    /// Members currently in the group's voice channel (as announced, E2E).
    pub voice: Vec<IdentityKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageView {
    pub id: MsgId,
    pub conv: ConvId,
    pub channel: Option<String>,
    pub from: IdentityKey,
    pub body: String,
    pub ts: u64,
    pub outgoing: bool,
    pub status: MessageStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageStatus {
    /// Encrypted locally, waiting for the network / the peer's keys.
    Pending,
    /// Accepted by the relay.
    Sent,
    Received,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CallPhase {
    /// We are ringing a peer.
    Outgoing,
    Active,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallView {
    pub room: RoomId,
    pub conv: ConvId,
    pub phase: CallPhase,
    /// Participants with verified media keys (excluding ourselves).
    pub participants: Vec<IdentityKey>,
    pub muted: bool,
    pub deafened: bool,
    pub audio_error: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub me: IdentityKey,
    pub display_name: String,
    pub voice: VoiceSettings,
    pub contacts: Vec<ContactView>,
    pub groups: Vec<GroupView>,
    pub history: Vec<(ConvId, Vec<MessageView>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    Ready(Box<Snapshot>),
    Connection(ConnState),
    Profile {
        display_name: String,
    },
    Contact(ContactView),
    ContactRemoved(IdentityKey),
    Group(GroupView),
    GroupRemoved(GroupId),
    Message(MessageView),
    MessageStatus {
        conv: ConvId,
        id: MsgId,
        status: MessageStatus,
    },
    IncomingCall {
        room: RoomId,
        from: IdentityKey,
    },
    IncomingCallCancelled {
        room: RoomId,
    },
    Call(Option<CallView>),
    /// Smoothed audio levels 0..1 (`None` = local microphone).
    Levels(Vec<(Option<IdentityKey>, f32)>),
    VoiceSettings(VoiceSettings),
    Notice(String),
    Error(String),
}
