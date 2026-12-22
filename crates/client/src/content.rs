//! Plaintext application messages carried inside the E2E layers.
//!
//! What the relay carries is a sealed envelope ([`hearth_crypto::seal`]): a
//! `DirectMessage` sealed to its recipient, or a `GroupMessage` sealed under
//! its group's key. Nothing tells the relay which of the two it is.

use crate::api::{CallId, Command, ConvId, MsgId};
use hearth_crypto::devices::SignedDevices;
use hearth_crypto::sender_key::{GroupId, SenderKeyDistribution};
use hearth_proto::{BlobId, IdentityKey};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupState {
    pub id: GroupId,
    pub name: String,
    pub admin: IdentityKey,
    pub members: Vec<IdentityKey>,
    pub channels: Vec<String>,
    /// Shared secret of the members: the key of the group's envelopes and of
    /// its calls, so the relay can link neither to the group.
    pub secret: [u8; 32],
    /// Seconds after which its messages disappear.
    pub lifetime: Option<u32>,
    /// Monotonic version; updates with a lower version are ignored, and of
    /// two with the same, everyone keeps the same one.
    pub version: u64,
}

impl GroupState {
    /// Whether `from` may add `me` to this group, new to us: only its
    /// admin, and only naming us.
    pub fn invites(&self, from: &IdentityKey, me: &IdentityKey) -> bool {
        self.admin == *from && self.members.contains(me)
    }

    /// The state as told to a member who was just removed: enough to learn
    /// it, but not the group's new secret.
    pub fn for_removed(&self) -> Self {
        Self {
            secret: [0; 32],
            ..self.clone()
        }
    }
}

/// An attachment: where its ciphertext is on the relay, the key to open it,
/// and what the recipient shows before downloading it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub blob: BlobId,
    pub key: [u8; 32],
    /// Bytes before encryption.
    pub size: u64,
    pub name: String,
    pub mime: String,
    /// Pixels, for images.
    pub dims: Option<(u32, u32)>,
    /// Length of a voice message, as the sender recorded it.
    pub duration_ms: Option<u32>,
}

/// What someone says: text, a file, or a file with a caption.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: MsgId,
    pub ts: u64,
    pub body: String,
    /// The message it answers, in the same conversation.
    pub reply: Option<MsgId>,
    pub file: Option<FileRef>,
    /// Seconds after which whoever has it forgets it.
    pub lifetime: Option<u32>,
}

impl Message {
    pub fn text(id: MsgId, ts: u64, body: String) -> Self {
        Self {
            id,
            ts,
            body,
            reply: None,
            file: None,
            lifetime: None,
        }
    }
}

/// What becomes of a message already sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Change {
    /// Its author has another text for it.
    Edit(String),
    /// Its author takes it back.
    Delete,
    React {
        emoji: String,
        on: bool,
    },
}

/// Who a device speaks for: the person, and the list of devices they signed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claim {
    pub person: IdentityKey,
    pub devices: SignedDevices,
}

/// What a device sends another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Direct {
    /// Until the other device has heard it.
    pub claim: Option<Claim>,
    /// The version of the list of its person's devices this goes to.
    pub knows: u64,
    pub content: DirectContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DirectContent {
    Message(Message),
    Change {
        id: MsgId,
        change: Change,
    },
    Profile {
        name: String,
    },
    /// Seconds after which the messages of the conversation now disappear.
    Lifetime(Option<u32>),
    /// From another of our own devices.
    Own(Own),
    /// Our devices changed: the claim that comes with it says how.
    Devices,
    /// Our profile came back from a backup: what we were told since is lost,
    /// and we may lack the keys of groups we share.
    Restored,
    /// Full group state, only accepted from the group admin.
    GroupState(GroupState),
    GroupLeave {
        group: GroupId,
    },
    SenderKey(SenderKeyDistribution),
    CallInvite {
        call: CallId,
    },
    CallCancel {
        call: CallId,
    },
    CallDecline {
        call: CallId,
    },
    CallKey {
        call: CallId,
        epoch: u32,
        key: [u8; 32],
    },
    /// Voice-channel presence for a group (E2E, so the relay can't link rooms to groups).
    VoicePresence {
        group: GroupId,
        joined: bool,
    },
}

/// What our devices tell each other (`engine/sync.rs`). A [`DirectContent`]
/// in it stays encoded: one inside the other without end, from anyone, would
/// exhaust the stack of who decodes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Own {
    /// It said this to `peer`.
    Sent { peer: IdentityKey, content: Vec<u8> },
    /// The user did this there, by its clock.
    Did { command: Box<Command>, at: u64 },
    /// The user no longer wants this message of someone else.
    Deleted { conv: ConvId, id: MsgId },
    /// A group we administer.
    Group(GroupState),
    /// It answered, refused or entered this call.
    Call(CallId),
    /// It entered or left the voice channel of a group.
    Voice { group: GroupId, joined: bool },
    /// What the user calls our devices.
    Names(HashMap<IdentityKey, String>),
    /// Its profile came back from a backup.
    Restored,
    /// Someone told this to those of our devices they knew.
    Heard { from: IdentityKey, content: Vec<u8> },
    HeardGroup {
        group: GroupId,
        from: IdentityKey,
        content: GroupContent,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GroupContent {
    Message { channel: String, message: Message },
    Change { id: MsgId, change: Change },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_member_learns_the_state_but_not_the_secret() {
        let state = GroupState {
            id: [1; 16],
            name: "team".into(),
            admin: [2; 32],
            members: vec![[2; 32]],
            channels: vec!["general".into()],
            secret: [3; 32],
            lifetime: None,
            version: 7,
        };
        let told = state.for_removed();
        assert_eq!(told.secret, [0; 32]);
        assert_eq!(
            GroupState {
                secret: state.secret,
                ..told
            },
            state
        );
    }

    #[test]
    fn only_the_admin_adds_us_to_a_group() {
        let state = GroupState {
            id: [1; 16],
            name: "team".into(),
            admin: [2; 32],
            members: vec![[2; 32], [4; 32]],
            channels: vec!["general".into()],
            secret: [3; 32],
            lifetime: None,
            version: 1,
        };
        assert!(state.invites(&[2; 32], &[4; 32]));
        assert!(!state.invites(&[4; 32], &[4; 32]), "a member");
        assert!(!state.invites(&[2; 32], &[5; 32]), "not naming us");
        assert!(!state.invites(&[5; 32], &[5; 32]));
    }
}
