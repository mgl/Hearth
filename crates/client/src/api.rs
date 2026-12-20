//! Public API between the client core and any UI.

use hearth_crypto::sender_key::GroupId;
use hearth_proto::{IdentityKey, RoomId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type MsgId = [u8; 16];

/// Largest file that can be sent.
pub const MAX_FILE: u64 = hearth_crypto::file::MAX_FILE;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    SetDisplayName(String),
    /// Use another relay (same format as [`ClientConfig::server`]), saved in
    /// the profile: answered by [`Event::Relay`], or [`Event::Error`] for an
    /// address that does not parse.
    SetRelay(String),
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
    /// Send a file (at most [`MAX_FILE`] bytes) with an optional caption.
    /// Progress comes as [`Event::Transfer`].
    SendFile {
        conv: ConvId,
        channel: Option<String>,
        name: String,
        data: Vec<u8>,
        caption: String,
    },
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
    /// Enumerate microphones and speakers; answered by [`Event::AudioDevices`].
    ListAudioDevices,
    /// Microphone and speakers to use; applies at once, including to a call
    /// in progress, and is saved with the profile.
    SetAudioDevices(DeviceChoice),
    Shutdown,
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
        retry_in_ms: u64,
        reason: String,
    },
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
    /// The text, or a file's caption.
    pub body: String,
    pub ts: u64,
    pub outgoing: bool,
    pub status: MessageStatus,
    pub attachment: Option<AttachmentView>,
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
}

impl AttachmentView {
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

/// A sound device. `id` is stable across restarts where the platform allows
/// (cpal device id on the desktop, `deviceId` in the browser); `name` is shown
/// to the user and also used to find the device again if its id changed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

/// The devices chosen by the user; `None` follows the system default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceChoice {
    pub input: Option<AudioDevice>,
    pub output: Option<AudioDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub me: IdentityKey,
    pub display_name: String,
    /// The relay's address, `None` until one is set.
    pub relay: Option<String>,
    pub voice: VoiceSettings,
    pub devices: DeviceChoice,
    pub contacts: Vec<ContactView>,
    pub groups: Vec<GroupView>,
    pub history: Vec<(ConvId, Vec<MessageView>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    Ready(Box<Snapshot>),
    Connection(ConnState),
    /// The relay now in use (its address).
    Relay(String),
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
    /// Link quality of the call in progress (see [`CallQuality`]).
    CallQuality(CallQuality),
    /// Smoothed audio levels 0..1 (`None` = local microphone).
    Levels(Vec<(Option<IdentityKey>, f32)>),
    VoiceSettings(VoiceSettings),
    /// Devices present now, in the platform's order (default device excluded:
    /// "system default" is [`DeviceChoice`]'s `None`).
    AudioDevices {
        inputs: Vec<AudioDevice>,
        outputs: Vec<AudioDevice>,
    },
    DeviceChoice(DeviceChoice),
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
    Notice(String),
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
