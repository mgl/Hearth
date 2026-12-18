//! Plaintext application messages carried inside the E2E layers.

use crate::api::MsgId;
use hearth_crypto::sender_key::{GroupId, GroupMessage, SenderKeyDistribution};
use hearth_crypto::session::DirectMessage;
use hearth_proto::{IdentityKey, RoomId};
use serde::{Deserialize, Serialize};

/// What the relay transports (opaque to it except for routing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Envelope {
    Direct(DirectMessage),
    Group(GroupMessage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupState {
    pub id: GroupId,
    pub name: String,
    pub admin: IdentityKey,
    pub members: Vec<IdentityKey>,
    pub channels: Vec<String>,
    /// Shared secret used to derive the voice room id (unlinkable for the relay).
    pub secret: [u8; 32],
    /// Monotonic version; updates with a lower or equal version are ignored.
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DirectContent {
    Text {
        id: MsgId,
        body: String,
        ts: u64,
    },
    Profile {
        name: String,
    },
    /// Full group state, only accepted from the group admin.
    GroupState(GroupState),
    GroupLeave {
        group: GroupId,
    },
    SenderKey(SenderKeyDistribution),
    CallInvite {
        room: RoomId,
    },
    CallCancel {
        room: RoomId,
    },
    CallDecline {
        room: RoomId,
    },
    CallKey {
        room: RoomId,
        epoch: u32,
        key: [u8; 32],
    },
    /// Voice-channel presence for a group (E2E, so the relay can't link rooms to groups).
    VoicePresence {
        group: GroupId,
        joined: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GroupContent {
    Text {
        id: MsgId,
        channel: String,
        body: String,
        ts: u64,
    },
}

/// Messages that must not be retried forever / persisted in an outbox (real-time signalling).
pub fn is_ephemeral(c: &DirectContent) -> bool {
    matches!(
        c,
        DirectContent::CallInvite { .. }
            | DirectContent::CallCancel { .. }
            | DirectContent::CallDecline { .. }
            | DirectContent::CallKey { .. }
            | DirectContent::VoicePresence { .. }
    )
}
