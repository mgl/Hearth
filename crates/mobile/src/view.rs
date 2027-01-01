//! What the app shows, in types that Kotlin and Swift can read.

use hearth_client::{CallId, ConvId, identity_to_string, parse_identity};

/// What to look at again.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Change {
    Home,
    /// The messages of a conversation, and maybe [`Home`] with them.
    Messages {
        conversation: String,
    },
    /// Something to tell the user.
    Error {
        text: String,
    },
    /// The profile is now that of the identity we joined: open it again.
    Joined,
    /// Something to notify the user of, who may not be looking. The choices
    /// they made about notifications already apply.
    Alert {
        conversation: String,
        channel: Option<String>,
        title: String,
        body: String,
        /// Without a sound.
        quiet: bool,
    },
    /// Someone calls.
    Rings {
        ringing: Ringing,
    },
    /// They no longer do, or another device answered.
    RingingOver {
        call: String,
    },
    /// What the relay needs to wake this phone may have changed
    /// ([`Client::wake_key`](crate::Client::wake_key)).
    Waking,
    /// The relay does not wake phones through the push service that we gave.
    NotWoken,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Home {
    pub account: Account,
    pub connection: Connection,
    pub joining: Joining,
    /// The digits to compare with those of the main device, while
    /// [`Joining::Compare`].
    pub check: String,
    /// Pinned ones first, then the latest message first.
    pub conversations: Vec<Conversation>,
    /// Those who call now, the first one first.
    pub ringing: Vec<Ringing>,
    pub in_call: Option<InCall>,
}

/// Someone calls us.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Ringing {
    pub call: String,
    pub from: String,
}

/// The call that we are in, or make.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InCall {
    pub conversation: String,
    pub title: String,
    /// They have not answered yet.
    pub calling: bool,
    /// Everyone else there.
    pub people: Vec<Talker>,
    pub muted: bool,
    /// Why there is no sound.
    pub trouble: Option<String>,
    /// Someone shows a video, which this app does not show yet.
    pub video: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Talker {
    pub name: String,
    /// Whether we hear each other.
    pub connected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Account {
    /// The profile is still being read.
    Loading,
    /// A new profile, to join to an identity.
    New,
    Joined,
    /// The main device took this phone off its identity.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Connection {
    Connecting,
    Connected,
    Offline {
        reason: String,
    },
    /// The relay is private, and did not let this phone in yet.
    NotLetIn,
    /// Whoever runs it took this phone's owner off it.
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Joining {
    No,
    /// The main device answered: the user compares the digits that both show
    /// ([`Home::check`]), and says so with `confirm_join`.
    Compare,
    /// The main device asks its user.
    Waiting,
    Copying,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Channel {
    pub name: String,
    /// Whether the user may write there.
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Room {
    pub name: String,
    /// How many are in it.
    pub talking: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    /// The last message, on one line.
    pub preview: String,
    /// When it came, in milliseconds since 1970.
    pub at: Option<u64>,
    pub unread: u32,
    pub muted: bool,
    pub pinned: bool,
    pub has_picture: bool,
    /// Those of a group; empty for a person.
    pub channels: Vec<Channel>,
    /// The voice rooms of a group that the user may enter.
    pub rooms: Vec<Room>,
    /// False for a stranger, or an invitation to a group, until the user
    /// accepts it on another device.
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Message {
    pub id: String,
    pub author: String,
    pub mine: bool,
    /// Without its form, and with what is hidden in it covered.
    pub body: String,
    /// The same, to show; nothing if there is no text.
    pub blocks: Vec<Block>,
    /// The web page it links to.
    pub preview: Option<Preview>,
    /// It was written in another conversation.
    pub forwarded: bool,
    /// In milliseconds since 1970.
    pub at: u64,
    pub status: Status,
    pub edited: bool,
    /// The message it answers.
    pub reply: Option<Quote>,
    pub file: Option<File>,
    pub reactions: Vec<Reaction>,
    /// It is a call, and this is how it went.
    pub call: Option<Call>,
}

/// Lines of a message that go together.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Block {
    pub kind: BlockKind,
    pub passages: Vec<Passage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BlockKind {
    Text,
    Quote,
    Code,
}

/// Some text that looks the same from end to end.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Passage {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    pub code: bool,
    /// Covered until the user asks for it.
    pub hidden: bool,
    /// A web page to open.
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Preview {
    pub url: String,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Status {
    Pending,
    Sent,
    Received,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Quote {
    /// Empty when the message is no longer there.
    pub author: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct File {
    pub name: String,
    pub size: u64,
    /// Length of a voice message.
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Reaction {
    pub emoji: String,
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Call {
    Missed,
    Declined,
    Ended { secs: u32 },
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex(s: &str) -> Option<[u8; 16]> {
    let digits = s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let n = u128::from_str_radix(s, 16).ok().filter(|_| digits)?;
    Some(n.to_be_bytes())
}

/// The call of a [`Ringing`].
pub(crate) fn parse_call(s: &str) -> Option<CallId> {
    let (a, b) = s.split_at_checked(32)?;
    let halves = [unhex(a)?, unhex(b)?];
    halves.as_flattened().try_into().ok()
}

/// How the app names a conversation: `@<ID>` or `#<group>`.
pub(crate) fn conv_id(c: &ConvId) -> String {
    match c {
        ConvId::Direct(id) => format!("@{}", identity_to_string(id)),
        ConvId::Group(g) => format!("#{}", hex(g)),
    }
}

pub(crate) fn parse_conv(s: &str) -> Option<ConvId> {
    match s.split_at_checked(1)? {
        ("@", id) => parse_identity(id).map(ConvId::Direct),
        ("#", g) => unhex(g).map(ConvId::Group),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversations_keep_their_names() {
        let person = hearth_client::parse_identity("11111111111111111111111111111111");
        for c in person
            .map(ConvId::Direct)
            .into_iter()
            .chain([ConvId::Group([0xab; 16])])
        {
            assert_eq!(parse_conv(&conv_id(&c)), Some(c));
        }
        let g = "ab".repeat(16);
        for bad in [
            String::new(),
            "é".into(),
            g.clone(),
            format!("@{g}"),
            format!("#{}", &g[1..]),
        ] {
            assert_eq!(parse_conv(&bad), None, "{bad}");
        }
        assert_eq!(unhex(&format!("+{}", &g[1..])), None);
        let call: CallId = std::array::from_fn(|i| i as u8);
        assert_eq!(parse_call(&hex(&call)), Some(call));
        assert_eq!(parse_call(&g), None);
    }
}
