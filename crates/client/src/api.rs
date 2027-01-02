//! Public API between the client core and any UI.

mod links;

use crate::antivirus::Scan;
use crate::markup::plain;
use crate::store::BackupKey;
use crate::text::Text;
use clos_proto::hex;
pub use links::{DeviceLink, GroupInvite, Invite, Link, page};

use crate::commands::BotCommand;
use crate::group::Person;
use crate::parts::{Act, ActOn, Answer, Parts};
use crate::rights::{Access, Role, RoleId};
use clos_crypto::sender_key::GroupId;
use clos_proto::{
    Decision, Health, IdentityKey, MemberInfo, Outside, Standing, WakeAddress, WakeKey,
};
use clos_video::Source;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

pub type MsgId = [u8; 16];

/// Largest file that can be sent, if the relay takes it ([`Event::MaxFile`]).
pub use clos_proto::MAX_FILE;
/// Largest file that goes through memory: [`Command::SendFile`] and
/// [`Command::FetchFile`], the only ones in a browser.
pub const MAX_IN_MEMORY: u64 = 100 << 20;

/// The loudest someone can be made in calls, in percent.
pub const MAX_VOLUME: u8 = 200;

/// Longest message or caption, in characters.
pub const MAX_MESSAGE: usize = 8000;
/// Longest name of a person, in characters.
pub const MAX_PERSON_NAME: usize = 48;
/// Longest custom status, in characters.
pub const MAX_STATUS: usize = 80;
/// Longest name of a group, in characters.
pub const MAX_GROUP_NAME: usize = 64;
/// Longest name of a channel, in characters.
pub const MAX_CHANNEL_NAME: usize = 32;
/// Members of a group, at most.
pub const MAX_MEMBERS: usize = 1000;
/// Members past which a group is large: they no longer each tell all the
/// others when they join, are online or change their picture.
pub const LARGE_GROUP: usize = 100;
/// Channels of a group, at most.
pub const MAX_CHANNELS: usize = 100;
/// Voice rooms of a group, at most.
pub const MAX_ROOMS: usize = 50;
/// Roles of a group, at most.
pub const MAX_ROLES: usize = 50;
/// Longest name of a role, in characters.
pub const MAX_ROLE_NAME: usize = 32;
/// People banned from a group, at most: past it, the first ones are
/// forgotten.
pub const MAX_BANNED: usize = 500;
/// The last messages of a group that who joins is given, besides those that
/// are pinned.
pub const PAST_MESSAGES: usize = 200;
/// Different reactions a message may have.
pub const MAX_REACTIONS: usize = 20;
/// Longest passage of a message that a reply quotes, in characters.
pub const MAX_QUOTE: usize = 1000;
/// Messages pinned in a conversation, at most.
pub const MAX_PINS: usize = 50;
/// In a group with more members, nobody says what they have read: each
/// message would bring its author as many receipts.
pub const RECEIPTS_MEMBERS: usize = 50;
/// Nobody is told who types in a group with more members: each device is told
/// on its own, every few seconds.
pub const TYPING_MEMBERS: usize = 20;
/// Requests of strangers waiting for an answer: IDs are free, so past this
/// many, those of new strangers are turned away.
pub const REQUESTS_MAX: usize = 100;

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
            .join("clos")
    }
}

/// The relay a profile uses, and the certificate hashes it accepts from it:
/// given with the address, or else learned on first use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    pub addr: String,
    pub pins: Vec<[u8; 32]>,
}

impl Relay {
    /// As one app hands it to another. A browser pins short-lived
    /// certificates, and the other apps the relay's own: neither can use the
    /// hashes of the other.
    pub fn portable(mut self) -> Self {
        if cfg!(target_arch = "wasm32") {
            self.pins.clear();
        }
        self
    }

    /// What [`Command::SetRelay`] takes, or none if it is no address.
    pub fn parse(s: &str) -> Option<Self> {
        let (addr, pins) = crate::net::parse_server(s).ok()?;
        Some(Self { addr, pins })
    }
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

/// The names of the relay; empty when there is none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayNames {
    /// What it says (untrusted, display only).
    pub announced: String,
    /// What the user prefers.
    pub chosen: String,
}

impl RelayNames {
    /// The one to show, if there is one.
    pub fn shown(&self) -> Option<&str> {
        let mut names = [&self.chosen, &self.announced].into_iter();
        names.find(|n| !n.is_empty()).map(String::as_str)
    }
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
    /// client has stopped, and its profile opens with this passphrase. Else
    /// [`Event::NotRestored`] says why, and the client goes on.
    Restore {
        /// One of [`crate::split_backup`].
        backup: Vec<u8>,
        passphrase: Passphrase,
        /// The identities of the other profiles, not to have one twice.
        here: Vec<IdentityKey>,
    },
    /// Show a code that adds a device to this identity, for ten minutes.
    /// Main device only. How it goes: [`Event::Linking`].
    LinkDevice,
    /// Both devices show the same digits. Main device: take the one that asked
    /// ([`LinkStep::Confirm`]). New device: take the profile
    /// ([`LinkStep::Compare`]).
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
    /// Call the relay so, for this device only; an empty name goes back to
    /// the one it announces. Answered by [`Event::RelayNames`].
    RenameRelay(String),
    /// Ask whoever runs a private relay to let us in ([`DoorView::outside`]),
    /// once: they see this name and note, and nothing else of us.
    AskToJoin {
        name: String,
        note: String,
    },
    /// The people of the private relay that we run, answered by
    /// [`Event::Members`].
    ListMembers,
    /// Let someone in there, or not, or no more. Answered by the new list.
    Decide {
        who: IdentityKey,
        what: Decision,
    },
    /// Refuse all those who ask to join, answered the same way.
    RefuseAll,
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
        reply: Option<Reply>,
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
    /// Pin a message for everyone in the conversation, or no longer: at most
    /// [`MAX_PINS`]. Any member of a group may.
    PinMessage {
        conv: ConvId,
        id: MsgId,
        on: bool,
    },
    /// Look for messages, here and nowhere else: answered by
    /// [`Event::Found`].
    Search(String),
    /// The whole of a conversation, of which [`Snapshot`] only has the last
    /// [`SNAPSHOT_HISTORY`] messages: answered by [`Event::History`].
    LoadHistory(ConvId),
    /// Send files from disk, the caption with the first. They are read as
    /// they go, and go on after a restart. [`Event::Error`] tells which
    /// cannot be sent; progress comes as [`Event::Transfer`].
    SendPaths {
        conv: ConvId,
        channel: Option<String>,
        paths: Vec<PathBuf>,
        caption: String,
        reply: Option<Reply>,
        /// Leave photos as they are: otherwise they lose what they hide, the
        /// place they were taken at first, and large ones are made smaller
        /// ([`crate::Look`]).
        original: bool,
    },
    /// Send a file (at most [`MAX_IN_MEMORY`] bytes) with an optional caption.
    /// Progress comes as [`Event::Transfer`].
    SendFile {
        conv: ConvId,
        channel: Option<String>,
        name: String,
        data: Vec<u8>,
        caption: String,
        reply: Option<Reply>,
        /// As in [`Command::SendPaths`].
        original: bool,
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
    /// `clos_voice::note`).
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
    /// Save a message's file as `to`, straight to disk; a restart does not
    /// stop it. Answered by [`Event::FileSaved`] or [`Event::FileFailed`].
    SaveFile {
        conv: ConvId,
        id: MsgId,
        to: PathBuf,
        /// Even if the antivirus refuses it: it is not asked.
        anyway: bool,
    },
    /// Stop sending or saving a file: answered by [`Event::FileFailed`].
    CancelFile {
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
    /// All of a conversation is read: every channel of a group.
    MarkRead(ConvId),
    /// One channel of a group is.
    ReadChannel(GroupId, String),
    /// The message `from` and those after it, in its channel, are unread
    /// again; without one, the last message of the channel, or of the
    /// conversation.
    MarkUnread {
        conv: ConvId,
        channel: Option<String>,
        from: Option<MsgId>,
    },
    /// Whether the authors of messages are told that we read them, and we
    /// are told who read ours: both, or neither.
    SetReceipts(bool),
    /// Which messages of a conversation raise an [`Event::Alert`], where the
    /// general settings do not suit it. All are still counted as unread, and
    /// its calls still ring.
    SetConvAlerts {
        conv: ConvId,
        alerts: ConvAlerts,
    },
    /// What we say of ourselves, beside our name.
    SetStatus(Option<Status>),
    /// Who sees whether we are online. With nobody, we see nobody either.
    SetSharing(Sharing),
    /// Who may reach us, and how.
    SetPrivacy(Privacy),
    /// Whether a contact may call us, when only some do ([`Callers::Chosen`]).
    LetCall {
        id: IdentityKey,
        on: bool,
    },
    /// Lock the app after so many minutes without the user, saved with the
    /// profile. The app counts them, and sends [`Command::Lock`].
    SetAutoLock(Option<u16>),
    /// Ask for the passphrase before anything shows again, if there is one:
    /// answered by [`Event::Lock`]. Messages still arrive, and their alerts
    /// tell nothing of them.
    Lock,
    /// Answered by [`Event::Lock`].
    Unlock(Passphrase),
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
    /// The user saw how many messages of a conversation were left out
    /// ([`ContactView::left_out`]).
    LeftOutSeen(ConvId),
    SetAlerts(AlertSettings),
    /// 1:1 call (rings the peer).
    StartCall(IdentityKey),
    AcceptCall(CallId),
    DeclineCall(CallId),
    /// Enter the first voice room of a group that we may.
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
    /// Whether a window shows what the client tells; one does at first.
    /// Without one, calls and alerts go on, and nothing is worked out only to
    /// be seen. One that opens later is told everything again, from
    /// [`Event::Ready`].
    Watch(bool),
    /// The user just did something: they are not absent
    /// ([`Preferences::absent_after`]).
    Present,
    /// Whether the desktop app goes on once its window is closed, saved with
    /// the profile.
    SetBackground(Option<bool>),
    /// Whether the desktop app looks for updates (`update`), saved with the
    /// profile.
    SetUpdates(bool),
    /// Whether the desktop app may use the graphics card for video; applies
    /// at once, and is saved with the profile.
    SetGraphicsCard(bool),
    /// Whether a screen we show is heard too (desktop); applies at once, and
    /// is saved with the profile.
    SetScreenSound(bool),
    /// Play the sound of a new message: the app knows if the user already
    /// sees it ([`Event::Alert`]).
    MessageSound,
    /// Light or dark, saved with the profile. The app applies it.
    SetAppearance(Appearance),
    /// How to go through a proxy; connects again, and is saved with the
    /// profile. Desktop only: browsers have their own.
    SetProxy(ProxySettings),
    SetPicker(PickerSettings),
    /// What the user prefers, saved with the profile. A shorter
    /// [`Preferences::history`] forgets at once what goes beyond it.
    SetPreferences(Preferences),
    /// The language of the interface (BCP 47); `None` follows the system.
    SetLanguage(Option<String>),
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
    /// The user is choosing what to show. From now on, [`Event::Screens`]
    /// says what can be shown, again whenever that changes, and
    /// [`Event::ScreenPreview`] what each looks like, until the next
    /// [`Command::ShowScreen`], which is `None` when they changed their mind,
    /// or the end of the call. Nothing where [`SYSTEM_PICKS_SCREEN`].
    ListScreens,
    Shutdown,
    /// Saved with the profile, for all those of the app.
    SetBackups(Backups),
    /// Make the backup of the day, sealed with the key of
    /// [`Backups::daily`]: answered by [`Event::DailyBackup`].
    BackUpDaily,
    /// Applies at once, including to a call in progress, and is saved with
    /// the profile.
    SetLoudness(Loudness),
    /// Listen to the microphone for a few seconds, then play what it heard;
    /// `false` stops there. Not during a call. Answered by [`Event::Trial`].
    TryMicrophone(bool),
    /// Whether movement comes before what is written in the screen we show:
    /// for a film or a game. Applies at once, and is not saved.
    SetSmoothScreen(bool),
    /// The same as [`Command::Search`], among some of the messages.
    Find(Query),
    /// Send a message again in another conversation, with its file. It says
    /// that it is forwarded, not who wrote it.
    Forward {
        conv: ConvId,
        id: MsgId,
        to: ConvId,
        channel: Option<String>,
    },
    /// What is being written in a conversation, saved with the profile; empty
    /// once it is sent.
    SetDraft {
        conv: ConvId,
        channel: Option<String>,
        text: String,
    },
    /// The user is typing there: to say as long as they do.
    Typing {
        conv: ConvId,
        channel: Option<String>,
    },
    /// Whether others see that we are typing, and we see that they are: both,
    /// or neither.
    SetTyping(bool),
    /// Whether the antivirus of this computer looks at each file before it is
    /// saved: [`Event::FileScan`] tells what it says (Windows).
    SetFileScan(bool),
    /// Whether our messages show what their link leads to: this device then
    /// opens it, and those who get the message do not (desktop).
    SetLinkPreviews(bool),
    /// Where to wake this device when it is away, for the key of
    /// [`Event::WakeKey`]; `None`: nowhere. Not saved: until the app says so
    /// after a start, the relay keeps what it has.
    WakeAt(Option<Box<WakeAddress>>),
    /// Whether the user compared our safety number with that of a contact.
    SetVerified {
        id: IdentityKey,
        on: bool,
    },
    /// Enter a voice room of a group.
    JoinRoom {
        group: GroupId,
        room: String,
    },
    AddRoom {
        group: GroupId,
        name: String,
    },
    /// A group keeps one.
    RemoveRoom {
        group: GroupId,
        name: String,
    },
    /// Whom a voice room is for.
    SetRoomAccess {
        group: GroupId,
        name: String,
        enter: Access,
    },
    /// Whom a channel is for: a group keeps one that everyone reads. Who may
    /// read it from now on gets what is said from then on.
    SetChannelAccess {
        group: GroupId,
        name: String,
        read: Access,
        write: Access,
    },
    /// Make a role, or change the one of this id.
    SetRole {
        group: GroupId,
        id: Option<RoleId>,
        name: String,
        color: u8,
        moderates: bool,
        /// Bots may give it: not if it moderates.
        by_bots: bool,
    },
    RemoveRole {
        group: GroupId,
        id: RoleId,
    },
    GiveRole {
        group: GroupId,
        id: RoleId,
        member: IdentityKey,
        on: bool,
    },
    /// Remove someone from a group for good, as an administrator or a
    /// moderator; with `messages`, delete the last ones they wrote too.
    BanGroupMember {
        group: GroupId,
        member: IdentityKey,
        messages: bool,
    },
    UnbanGroupMember {
        group: GroupId,
        member: IdentityKey,
    },
    /// Delete a message of someone else for the whole group, as an
    /// administrator or a moderator. All see who did.
    RemoveMessage {
        group: GroupId,
        id: MsgId,
    },
    /// Whether who joins a group is given its last messages.
    GivePast {
        group: GroupId,
        on: bool,
    },
    /// This profile is a bot's, which has these commands.
    ActAsBot(Vec<BotCommand>),
    /// Whether a bot gets all that is written in a group, or what is addressed
    /// to it.
    SetBotAccess {
        group: GroupId,
        bot: IdentityKey,
        reads_all: bool,
    },
    /// Say something with parts, as a bot. The text may be empty.
    SendParts {
        conv: ConvId,
        channel: Option<String>,
        body: String,
        reply: Option<Reply>,
        parts: Parts,
    },
    /// Give another text and other parts to a message of ours, as a bot.
    SetParts {
        conv: ConvId,
        id: MsgId,
        body: String,
        parts: Option<Parts>,
    },
    /// Use the parts of a message of a bot, or fill the form that it asks for.
    Act {
        conv: ConvId,
        on: ActOn,
        act: Act,
    },
    /// Answer what `to` did, as a bot.
    Answer {
        to: IdentityKey,
        on: ActOn,
        answer: Answer,
    },
    /// How high the videos of those in the call are shown, in pixels of the
    /// screen: the tallest of each one's, 0 for someone whose videos are not
    /// shown. Those not named are shown as large as can be. The relay then
    /// sends a small one in no more detail than can be seen.
    ShowSizes(Vec<(IdentityKey, u16)>),
}

/// Which messages to find ([`Command::Find`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    /// All of its words are in the text, or in the name of the file.
    pub text: String,
    /// Who wrote them.
    pub from: Option<IdentityKey>,
    /// The oldest, in milliseconds since 1970.
    pub since: Option<u64>,
    pub with: Option<Holds>,
}

impl Query {
    /// Whether it asks for nothing.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.from.is_none()
            && self.since.is_none()
            && self.with.is_none()
    }
}

/// What a message has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Holds {
    Picture,
    /// Any but a picture or a voice message.
    File,
    Link,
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
    /// The title of a window, the model of a screen; may be empty.
    pub name: String,
    pub window: bool,
    /// What tells it from the others: the program of a window, the size of a
    /// screen. May be empty.
    pub about: String,
    /// A window put away: it has no picture until it is brought back.
    pub minimized: bool,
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

/// What someone says of themselves, for as long as they chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub text: String,
    /// When it is over, in milliseconds since 1970.
    pub until: Option<u64>,
}

/// Whether someone is there, as they let us know.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Presence {
    /// Or they do not tell.
    #[default]
    Offline,
    /// They do not want to be disturbed.
    Busy,
    Online,
}

/// Who may see whether we are online.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Audience {
    #[default]
    Nobody,
    Contacts,
    /// Our contacts and the members of our groups.
    Groups,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sharing {
    pub with: Audience,
    /// Appear offline for now, and still see the others.
    pub invisible: bool,
}

/// Who may reach us, and how. Shared by our devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Privacy {
    /// Whether those who are not our contacts may write to us, and wait for
    /// an answer. Without it, what they send is dropped.
    pub requests: bool,
    pub groups: Inviters,
    pub calls: Callers,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            requests: true,
            groups: Inviters::default(),
            calls: Callers::default(),
        }
    }
}

/// Who may add us to a group. The link of a group is another way in, which we
/// take ourselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Inviters {
    /// Our contacts, at once; the others ask, if they may
    /// ([`Privacy::requests`]).
    #[default]
    Contacts,
    /// Everyone asks, our contacts too.
    Ask,
    Nobody,
}

/// Whose calls ring. Those of our other contacts show as missed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Callers {
    #[default]
    Contacts,
    /// Those with [`ContactView::calls`].
    Chosen,
}

/// How [`Command::Lock`] or [`Command::Unlock`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LockState {
    Open,
    Locked,
    WrongPassphrase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactView {
    pub id: IdentityKey,
    pub name: String,
    /// Name the peer announced for itself (untrusted, display only).
    pub announced_name: Option<String>,
    /// Once we know them.
    pub picture: Option<Arc<Vec<u8>>>,
    /// The same.
    pub status: Option<Status>,
    /// Added explicitly by the user (vs. someone who messaged us first).
    pub accepted: bool,
    pub unread: u32,
    /// Not all its messages make an alert, by `alerts` or the general settings.
    pub muted: bool,
    pub alerts: ConvAlerts,
    pub pinned: bool,
    /// Seconds after which its new messages disappear.
    pub lifetime: Option<u32>,
    /// Messages, changes and calls of theirs that were dropped: too many came
    /// at once.
    pub left_out: u32,
    /// Whether they may call us when only some do ([`Callers::Chosen`]).
    pub calls: bool,
    /// The user compared our safety number with theirs.
    pub verified: bool,
    /// The commands of who says that they are a bot.
    pub bot: Option<Vec<BotCommand>>,
}

/// Messages kept of a stranger, or of a group we have not accepted.
pub const HISTORY_OF_REQUEST: usize = 100;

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
    /// Those we read.
    pub channels: Vec<ChannelView>,
    pub roles: Vec<Role>,
    /// Who has roles, and theirs.
    pub holders: BTreeMap<IdentityKey, BTreeSet<RoleId>>,
    pub banned: Vec<IdentityKey>,
    /// The members whose messages we may delete, and whom we may remove and
    /// ban.
    pub under_us: Vec<IdentityKey>,
    /// Whether we may delete the messages of those who are gone, too.
    pub moderates: bool,
    /// Whether who joins is given the last messages.
    pub past: bool,
    /// The members that are bots.
    pub bots: Vec<BotView>,
    /// Of all its channels.
    pub unread: u32,
    /// The channels with unread messages, and how many.
    pub unread_in: Vec<(String, u32)>,
    /// Not all its messages make an alert, by `alerts` or the general settings.
    pub muted: bool,
    pub alerts: ConvAlerts,
    pub pinned: bool,
    /// Seconds after which its new messages disappear.
    pub lifetime: Option<u32>,
    /// What was dropped of it, as for a contact.
    pub left_out: u32,
    /// The voice rooms we may enter.
    pub rooms: Vec<RoomView>,
}

impl GroupView {
    pub fn bot(&self, id: &IdentityKey) -> Option<&BotView> {
        self.bots.iter().find(|b| b.id == *id)
    }

    pub fn channel(&self, name: &str) -> Option<&ChannelView> {
        self.channels.iter().find(|c| c.name == name)
    }

    /// The channel to open first.
    pub fn first_channel(&self) -> Option<String> {
        self.channels.first().map(|c| c.name.clone())
    }

    /// The voice room to enter when none is named: where most people are.
    pub fn busiest_room(&self) -> Option<&RoomView> {
        // the first of those with as many
        self.rooms.iter().rev().max_by_key(|r| r.people.len())
    }

    /// The roles of a member, in the order of the group.
    pub fn roles_of(&self, member: &IdentityKey) -> impl Iterator<Item = &Role> {
        let held = self.holders.get(member);
        let has = move |r: &&Role| held.is_some_and(|held| held.contains(&r.id));
        self.roles.iter().filter(has)
    }

    /// Whether we may delete the messages of `from` for everyone.
    pub fn may_delete(&self, from: &IdentityKey) -> bool {
        self.under_us.contains(from) || self.moderates && !self.members.contains(from)
    }

    /// Who is in some voice room.
    pub fn talking(&self) -> impl Iterator<Item = &IdentityKey> {
        self.rooms.iter().flat_map(|r| &r.people)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotView {
    pub id: IdentityKey,
    /// All that is written, rather than what is addressed to it.
    pub reads_all: bool,
    /// None if it has not told of any.
    pub commands: Vec<BotCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelView {
    pub name: String,
    pub read: Access,
    pub write: Access,
    /// Whether we may write there.
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomView {
    pub name: String,
    pub enter: Access,
    /// Who is there (as announced, E2E).
    pub people: Vec<IdentityKey>,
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
    /// What it answers, which may no longer be there.
    pub reply: Option<Reply>,
    pub edited: bool,
    /// Each reaction and who had it, oldest first.
    pub reactions: Vec<(String, Vec<IdentityKey>)>,
    /// Whether it is pinned, since it was first.
    pub pin: Option<Pin>,
    /// Those who said that they read it, if it is ours. If not, us, once we
    /// told its author.
    pub read_by: Vec<IdentityKey>,
    /// When it disappears, in the same unit as `ts`.
    pub expires: Option<u64>,
    /// Not a message but a call, and how it went.
    pub call: Option<CallEnd>,
    /// What its link leads to.
    pub preview: Option<Preview>,
    /// It comes from another conversation.
    pub forwarded: bool,
    /// It was deleted by this other member of the group, who may: nothing is
    /// left of it but who wrote it, and when.
    pub removed: Option<IdentityKey>,
    /// Said before we joined the group, as this member told it when they let
    /// us in: nothing else proves it.
    pub given: Option<IdentityKey>,
    /// Those of a bot.
    pub parts: Option<Arc<Parts>>,
}

/// What a link leads to, as whoever sent it saw it: they may say anything, so
/// the link itself shows too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// The first link of the message.
    pub url: String,
    pub title: String,
    pub text: String,
    /// A small JPEG.
    pub picture: Option<Arc<Vec<u8>>>,
}

/// The message that another answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub to: MsgId,
    /// The passage it is about. Whoever answers chose it: show it as
    /// [`MessageView::quoted`] does.
    pub quote: Option<String>,
}

impl From<MsgId> for Reply {
    fn from(to: MsgId) -> Self {
        Self { to, quote: None }
    }
}

/// Who last pinned a message, or took it down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub on: bool,
    pub by: IdentityKey,
    /// The last one to do it wins, by its clock.
    pub at: u64,
}

impl MessageView {
    pub fn pinned(&self) -> bool {
        self.pin.is_some_and(|p| p.on)
    }

    /// The passage of this message that `reply` quotes, if it is there, as
    /// typed or as it shows: nobody has another say what they did not, or no
    /// longer.
    pub fn quoted<'a>(&self, reply: &'a Reply) -> Option<&'a str> {
        let quote = reply.quote.as_deref()?;
        let there = self.body.contains(quote) || plain(&self.body).contains(quote);
        (reply.to == self.id && there).then_some(quote)
    }

    /// Its text with that of its card, for where a card does not show. Of
    /// buttons alone, what they say.
    pub fn text(&self) -> Cow<'_, str> {
        match &self.parts {
            Some(parts) => parts.around(&self.body).into(),
            None => self.body.as_str().into(),
        }
    }

    /// Whether it counts as unread until seen.
    pub fn is_news(&self) -> bool {
        !self.outgoing
            && self.removed.is_none()
            && matches!(self.call, None | Some(CallEnd::Missed))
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
    /// The voice room of a group.
    pub room: Option<String>,
    pub phase: CallPhase,
    /// Everyone else in the call. All of them have our key and may hear us, so
    /// all of them are to be shown.
    pub participants: Vec<IdentityKey>,
    /// Those of them whose key we do not have yet: they hear us, and we do not
    /// hear them.
    pub connecting: Vec<IdentityKey>,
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
    pub absence: Absence,
    /// The relay does not forward our voice at present: the call is large,
    /// and enough others talk.
    pub unheard: bool,
}

/// Whether the user seems to have left their computer in a call: the videos of
/// the others then stop coming, and our camera is paused, until they are back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Absence {
    #[default]
    Here,
    /// Within a minute, unless they do something.
    Soon,
    Absent,
}

impl CallView {
    /// Whether we hear `who`, and they hear us.
    pub fn connected(&self, who: &IdentityKey) -> bool {
        self.participants.contains(who) && !self.connecting.contains(who)
    }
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
        u8::from(self.echo_cancellation)
            | u8::from(self.noise_suppression) << 1
            | u8::from(self.auto_gain) << 2
    }
    pub fn from_bits(b: u8) -> Self {
        Self {
            echo_cancellation: b & 1 != 0,
            noise_suppression: b & 2 != 0,
            auto_gain: b & 4 != 0,
        }
    }
}

/// Light or dark, or as the system is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

/// Which HTTP proxy to go through (desktop).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyMode {
    /// The one the environment (`HTTPS_PROXY`) or the system names, if any,
    /// when UDP does not pass.
    #[default]
    System,
    /// None, whatever they name.
    Off,
    /// This one, for everything: nothing goes around it.
    Manual,
}

/// The rest is kept, unused, when the mode is not [`ProxyMode::Manual`].
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    /// As typed: see [`Self::server`].
    pub address: String,
    /// `DOMAIN\user` for a Windows account; empty to give none.
    pub user: String,
    pub password: String,
}

impl ProxySettings {
    /// The `host:port` of the address, which may start with `http://`; none
    /// if it is not the address of an HTTP proxy.
    pub fn server(&self) -> Option<&str> {
        let a = self.address.trim();
        let a = a.strip_prefix("http://").unwrap_or(a);
        let a = a.strip_suffix('/').unwrap_or(a);
        let (host, port) = a.rsplit_once(':')?;
        let name = match host.strip_prefix('[') {
            Some(v6) => v6.strip_suffix(']')?,
            None => Some(host).filter(|h| !h.contains(':'))?,
        };
        let odd = |c: char| c.is_whitespace() || c.is_control() || "/@[]?#".contains(c);
        let port = port.parse::<u16>().is_ok_and(|p| p > 0);
        (port && !name.is_empty() && !name.contains(odd)).then_some(a)
    }
}

/// Without the password, which stays out of logs.
impl std::fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxySettings")
            .field("mode", &self.mode)
            .field("address", &self.address)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// What the user picks emojis with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickerSettings {
    /// The emojis used last, the latest first.
    pub recent: Vec<String>,
    /// The skin tone of emojis: 0 for the usual yellow, then 1, the lightest,
    /// to 5.
    pub tone: u8,
}

/// When the app shows the bar that goes from one relay to another.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayBar {
    #[default]
    WhenSeveral,
    Always,
    Never,
}

/// The most that our videos take of the connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoQuality {
    /// What the connections of all can take.
    #[default]
    Best,
    Medium,
    Low,
}

impl VideoQuality {
    /// In bits per second, the camera and the screen together.
    pub fn most(self) -> u32 {
        match self {
            Self::Best => clos_proto::rate::MAX_VIDEO,
            Self::Medium => 1_000_000,
            Self::Low => 300_000,
        }
    }
}

/// How loud our microphone is for the others, and all that Clos plays is for
/// us, in percent, up to [`MAX_VOLUME`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loudness {
    pub microphone: u8,
    pub speakers: u8,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            microphone: 100,
            speakers: 100,
        }
    }
}

/// Where a trial of the microphone is ([`Command::TryMicrophone`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trial {
    /// Speak: [`Event::Levels`] tells how loud.
    Listening,
    /// What was said is played.
    Playing,
}

/// What people like differently. Most of it is for the app to apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    /// In percent.
    pub text_size: u8,
    /// 3:30 PM rather than 15:30.
    pub twelve_hours: bool,
    /// Nothing moves that does not have to.
    pub still: bool,
    /// Enter sends; else it starts a line, and Ctrl+Enter sends.
    pub enter_sends: bool,
    /// Pictures are downloaded and shown as they arrive, else once asked for.
    pub show_pictures: bool,
    /// Where files are saved; `None` asks for each.
    pub downloads: Option<PathBuf>,
    /// The messages that each conversation keeps on this device.
    pub history: u32,
    pub video: VideoQuality,
    /// Minutes without the user in a call before its videos stop
    /// ([`Absence`]); `None`: they never do.
    pub absent_after: Option<u16>,
    pub relay_bar: RelayBar,
    /// The keyboard shortcuts that are not the usual ones: the keys of each by
    /// the name that the app gives it, nothing for one that has none. The app
    /// alone reads them.
    pub shortcuts: BTreeMap<String, String>,
}

impl Preferences {
    /// What [`Self::history`] may be: all of it is in memory.
    pub const HISTORY: std::ops::RangeInclusive<u32> = 1000..=50_000;
    /// How many [`Self::shortcuts`] are kept, and how long each may be.
    pub const SHORTCUTS: usize = 64;
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            text_size: 100,
            twelve_hours: false,
            still: false,
            enter_sends: true,
            show_pictures: true,
            downloads: None,
            history: 5000,
            video: VideoQuality::Best,
            absent_after: Some(10),
            relay_bar: RelayBar::WhenSeveral,
            shortcuts: BTreeMap::new(),
        }
    }
}

/// What keeps the profiles from being lost with this device. A copy of a
/// profile has none of it but when it was made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backups {
    /// When the last one was made, by hand or not, in ms.
    pub last: Option<u64>,
    /// When to remind the user of them, in ms.
    pub remind: u64,
    /// One is made each day (desktop).
    pub daily: Option<DailyBackup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyBackup {
    /// Each one takes the place of the last.
    pub place: BackupPlace,
    pub key: BackupKey,
    /// When the last one was made, in ms.
    pub last: Option<u64>,
    /// When to ask whether the user still knows the passphrase, in ms.
    pub check: u64,
}

/// Where the backup of each day goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupPlace {
    /// A file of this computer: on another disk, or in a folder that a
    /// service keeps online.
    File(PathBuf),
    /// Online, sent by the app itself.
    Bucket(Box<Bucket>),
}

impl BackupPlace {
    /// As the user reads it.
    pub fn shown(&self) -> String {
        match self {
            Self::File(file) => file.display().to_string(),
            Self::Bucket(b) => b.shown(),
        }
    }
}

/// An object of a storage service that speaks the S3 protocol, and what lets
/// us write it. The service only gets what the passphrase of the backup
/// sealed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    /// `https://` and the name of the service, without the bucket.
    pub endpoint: String,
    /// Empty where the service has none: it is then signed for `us-east-1`.
    pub region: String,
    pub name: String,
    pub access_key: String,
    pub secret_key: String,
    /// The name of the backup in the bucket.
    pub object: String,
}

impl Bucket {
    /// The start of the name of each backup, in a folder or in a bucket.
    pub const PREFIX: &str = "clos-backup-";

    /// A name of its own for the backups of this device: others may use the
    /// same place.
    pub fn fresh_name() -> String {
        let name: [u8; 4] = clos_crypto::prims::random();
        format!("{}{}.clos", Self::PREFIX, hex(&name))
    }

    pub fn shown(&self) -> String {
        let service = self.endpoint.trim_start_matches("https://");
        let service = service.trim_start_matches("http://").trim_end_matches('/');
        format!("{service}/{}/{}", self.name, self.object)
    }
}

/// Without its keys: it goes to logs.
impl std::fmt::Debug for Bucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bucket({})", self.shown())
    }
}

const DAY_MS: u64 = 24 * 3600 * 1000;

impl Backups {
    /// Of a new profile: it has little to lose yet.
    pub(crate) fn new(now: u64) -> Self {
        Self {
            remind: now + 3 * DAY_MS,
            ..Self::default()
        }
    }

    /// One was just made, by hand: it is of use for some time.
    pub fn made(now: u64) -> Self {
        Self {
            last: Some(now),
            remind: now + 30 * DAY_MS,
            daily: None,
        }
    }

    /// The user does not want to hear of it now.
    pub fn later(&mut self, now: u64) {
        self.remind = now + 7 * DAY_MS;
        if let Some(d) = self.daily.as_mut().filter(|d| d.check <= now) {
            d.check = now + 7 * DAY_MS;
        }
    }

    /// There is something new to lose.
    pub fn sooner(&mut self, now: u64) {
        self.remind = self.remind.min(now + 3 * DAY_MS);
    }

    /// The one of the day was made.
    pub fn made_daily(&mut self, now: u64) {
        self.last = Some(now);
        // past that, something stops them
        self.remind = now + 3 * DAY_MS;
        if let Some(d) = &mut self.daily {
            d.last = Some(now);
        }
    }

    /// That of the day is to be made.
    pub fn due(&self, now: u64) -> Option<&DailyBackup> {
        // (the clock may have gone back)
        let recent = |last: u64| last <= now && now - last < DAY_MS;
        self.daily.as_ref().filter(|d| !d.last.is_some_and(recent))
    }
}

impl DailyBackup {
    /// In `folder`, under a name of its own: other devices may use the same
    /// folder.
    pub fn new(folder: &std::path::Path, key: BackupKey, now: u64) -> Self {
        let file = folder.join(Bucket::fresh_name());
        Self::at(BackupPlace::File(file), key, now)
    }

    pub fn at(place: BackupPlace, key: BackupKey, now: u64) -> Self {
        Self {
            place,
            key,
            last: None,
            check: now + 7 * DAY_MS,
        }
    }

    /// The user knows it: not to be asked for some time.
    pub fn checked(&mut self, now: u64) {
        self.check = now + 180 * DAY_MS;
    }
}

/// Which messages make an alert.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tell {
    #[default]
    All,
    /// In a group, those that name us. Nobody has to be named in a
    /// conversation with one person: all of them there.
    Mentions,
    Nothing,
}

/// What the user chose for one conversation. The rest is as in
/// [`AlertSettings`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvAlerts {
    pub messages: Option<Tell>,
    /// In a group.
    pub everyone: Option<bool>,
}

/// How the user is told of what happens while they look elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSettings {
    /// Off, no alert at all. Calls still ring.
    pub enabled: bool,
    /// Of contacts, and of strangers who write.
    pub contacts: Tell,
    /// Of groups, and of invitations to one.
    pub groups: Tell,
    /// Whether `@everyone` names us too.
    pub everyone: bool,
    /// No alert, and calls do not ring.
    pub do_not_disturb: bool,
    /// Alerts show the text of messages.
    pub preview: bool,
    /// Heard when a message arrives.
    pub message_sound: bool,
    /// Heard when a call goes out or ends, and when someone joins or leaves
    /// it.
    pub call_sounds: bool,
    /// Calls ring; they show in any case.
    pub ring: bool,
    /// Of all these sounds, in percent.
    pub volume: u8,
}

impl AlertSettings {
    /// What the sounds are multiplied by.
    pub fn gain(&self) -> f32 {
        f32::from(self.volume.min(100)) / 100.0
    }
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            contacts: Tell::All,
            groups: Tell::All,
            everyone: true,
            do_not_disturb: false,
            preview: true,
            message_sound: true,
            call_sounds: true,
            ring: true,
            volume: 100,
        }
    }
}

impl AlertSettings {
    /// Which messages of `conv` make an alert.
    pub fn tells(&self, conv: &ConvId, own: &ConvAlerts) -> Tell {
        match conv {
            ConvId::Direct(_) => match own.messages.unwrap_or(self.contacts) {
                Tell::Mentions => Tell::All,
                tell => tell,
            },
            ConvId::Group(_) => own.messages.unwrap_or(self.groups),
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
    pub title: Text,
    pub body: Text,
    /// Without a sound.
    pub quiet: bool,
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

/// How far a group is, member by member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupProgress {
    pub step: GroupStep,
    /// Members seen to.
    pub done: usize,
    pub total: usize,
}

/// What each member of a group is written to alone for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GroupStep {
    /// They are told of the group.
    Inviting,
    /// They get the key of what we write there: once, before a first message.
    GivingKeys,
}

/// How adding a device goes, on both of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkStep {
    /// It is over, or was stopped.
    Idle,
    /// Main device: the code to type on the new one.
    Code(String),
    /// Main device: this one typed it, and waits for our answer. To give only
    /// if it shows `check` too: six digits, in two groups.
    Confirm { name: String, check: String },
    /// New device: the main one answered. To go on with
    /// [`Command::ConfirmDevice`] only if it shows `check` too.
    Compare { check: String },
    /// New device: waiting for the main one.
    Waiting,
    /// The profile is being copied.
    Copying,
}

/// Where we stand at a private relay. Nothing in it: the relay is open to all,
/// or did not answer yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorView {
    /// It does not let us in: nothing is sent nor received until it does.
    pub outside: Option<Outside>,
    /// It does, and we may run it.
    pub standing: Option<Standing>,
    /// How many people wait for our answer, if we run it.
    pub waiting: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub me: IdentityKey,
    /// Our commands, if we are a bot.
    pub bot: Option<Vec<BotCommand>>,
    /// The main one first.
    pub own_devices: Vec<DeviceView>,
    /// The main device took this one off the list: it is offline for good.
    pub removed: bool,
    pub display_name: String,
    pub picture: Option<Arc<Vec<u8>>>,
    pub status: Option<Status>,
    pub sharing: Sharing,
    pub privacy: Privacy,
    /// See [`Event::TurnedAway`].
    pub turned_away: u32,
    /// Minutes ([`Command::SetAutoLock`]).
    pub auto_lock: Option<u16>,
    /// [`Command::SetReceipts`].
    pub receipts: bool,
    /// [`Command::SetTyping`].
    pub typing: bool,
    /// `None` until one is set.
    pub relay: Option<Relay>,
    pub relay_names: RelayNames,
    pub door: DoorView,
    pub voice: VoiceSettings,
    pub loudness: Loudness,
    pub push_to_talk: PushToTalk,
    /// Whether the desktop app goes on once its window is closed. `None`: it
    /// does, and the user was not told yet.
    pub background: Option<bool>,
    pub backups: Backups,
    /// Whether the desktop app looks for updates.
    pub updates: bool,
    /// Whether the desktop app may use the graphics card for video.
    pub graphics_card: bool,
    /// Whether a screen we show is heard too (desktop).
    pub screen_sound: bool,
    pub link_previews: bool,
    /// Whether the antivirus looks at files before they are saved.
    pub file_scan: bool,
    pub appearance: Appearance,
    pub proxy: ProxySettings,
    pub picker: PickerSettings,
    pub preferences: Preferences,
    /// `None` follows the system.
    pub language: Option<String>,
    pub devices: DeviceChoice,
    pub alerts: AlertSettings,
    /// Those not at 100 % ([`Command::SetVolume`]).
    pub volumes: Vec<(IdentityKey, u8)>,
    /// Whether a passphrase protects the profile.
    pub passphrase: bool,
    pub contacts: Vec<ContactView>,
    pub groups: Vec<GroupView>,
    pub blocked: Vec<(IdentityKey, String)>,
    /// What was being written, by conversation and channel.
    pub drafts: Vec<((ConvId, Option<String>), String)>,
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
    /// After a change, of the relay or of a name.
    RelayNames(RelayNames),
    /// After a change.
    Door(DoorView),
    /// Those who are in, who ask to be, and who were refused.
    Members(Vec<MemberInfo>),
    Profile {
        display_name: String,
        picture: Option<Arc<Vec<u8>>>,
    },
    /// Our own, after a change.
    Status(Option<Status>),
    Sharing(Sharing),
    Privacy(Privacy),
    /// How many people our choice of [`Privacy`] turned away since it last
    /// changed.
    TurnedAway(u32),
    Lock(LockState),
    /// [`Command::SetReceipts`], after a change.
    Receipts(bool),
    /// [`Command::SetTyping`], after a change.
    SharesTyping(bool),
    /// Those who are typing in a conversation, or in a channel of a group,
    /// after a change.
    Typing {
        conv: ConvId,
        channel: Option<String>,
        who: Vec<IdentityKey>,
    },
    /// Someone is there, or no longer: nobody is until this says so.
    Presence {
        id: IdentityKey,
        presence: Presence,
    },
    /// We come back after longer than the relay keeps messages: those written
    /// between the two times never reach this device.
    Away {
        from: u64,
        to: u64,
    },
    /// For how many seconds the relay keeps the messages of who is away.
    KeepsMessages(u64),
    /// For how many seconds it keeps files.
    KeepsFiles(u64),
    /// How the relay does, after a change. It holds what was announced while
    /// the relay is stopped.
    RelayHealth(Health),
    /// Whether a passphrase now protects the profile (it is saved with it).
    Passphrase(bool),
    /// A copy of the profile, to keep in a file.
    Backup(Vec<u8>),
    /// The profile of a backup, or that of our main device, has taken the
    /// place of this one.
    Restored,
    /// It has not, after an [`Event::Error`]: as its identity is `here`, or
    /// for a reason that another try may not have.
    NotRestored {
        here: bool,
    },
    /// All of them, after a change.
    OwnDevices(Vec<DeviceView>),
    Linking(LinkStep),
    /// Bytes of the profile copied so far ([`LinkStep::Copying`]).
    Copied {
        done: u64,
        total: u64,
    },
    /// The main device took this one off the list.
    Removed,
    Contact(ContactView),
    ContactRemoved(IdentityKey),
    /// Everyone blocked and the names they had, after a change.
    Blocked(Vec<(IdentityKey, String)>),
    Group(GroupView),
    GroupRemoved(GroupId),
    /// Something that a group waits for takes time: how far it is, a few times
    /// a second, then `None` once it is over.
    GroupProgress(GroupId, Option<GroupProgress>),
    Message(MessageView),
    /// A message was edited, pinned or read, or its reactions changed.
    MessageChanged(MessageView),
    MessageDeleted {
        conv: ConvId,
        id: MsgId,
    },
    /// The last messages that `query` asks for, latest first.
    Found {
        query: Query,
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
    /// `None`: it is over.
    Trial(Option<Trial>),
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
    /// What can be shown, screens first, then windows from the one in front.
    Screens(Vec<ScreenView>),
    /// What a [screen or a window](ScreenView::id) looks like now, small.
    ScreenPreview {
        id: String,
        picture: crate::video::Picture,
    },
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
        /// Shared with the engine's cache: a large file is not copied.
        data: Arc<Vec<u8>>,
    },
    /// Files that were given to send and show nowhere yet: they are read,
    /// and photos made smaller. After a change.
    Preparing(usize),
    /// A message's file is where the user wanted it.
    FileSaved {
        conv: ConvId,
        id: MsgId,
    },
    /// The antivirus looks at a file being saved, then its answer, before
    /// [`Event::FileSaved`]. After [`Scan::Virus`], the file is not saved.
    FileScan {
        conv: ConvId,
        id: MsgId,
        scan: Scan,
    },
    /// The largest file that the relay takes, once connected.
    MaxFile(u64),
    /// A file could not be uploaded or downloaded.
    FileFailed {
        conv: ConvId,
        id: MsgId,
        reason: Text,
    },
    /// The voice message being recorded, a few times a second; `None` once
    /// it is sent or dropped.
    Recording(Option<RecordingView>),
    /// The voice message being played, a few times a second; `None` when it
    /// ends or stops.
    Playing(Option<PlayingView>),
    Notice(Text),
    Error(Text),
    /// As [`Event::Backup`], for [`Command::BackUpDaily`]; `None` if it could
    /// not be made.
    DailyBackup(Option<Vec<u8>>),
    /// What the relay wakes devices with, once connected; `None` if it wakes
    /// nobody.
    WakeKey(Option<WakeKey>),
    /// The relay cannot wake this device where [`Command::WakeAt`] said.
    NoWaking,
    /// We are a bot, and `from` did this with a message of ours.
    Acted {
        conv: ConvId,
        channel: Option<String>,
        from: IdentityKey,
        on: ActOn,
        act: Act,
    },
    /// A bot got what we did (`None`), or answers it.
    Answered {
        conv: ConvId,
        channel: Option<String>,
        bot: IdentityKey,
        on: ActOn,
        answer: Option<Answer>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_are_spoken_of_when_it_is_time() {
        assert_eq!(DAY_MS, 86_400_000);
        let mut b = Backups::new(10);
        assert_eq!((b.last, b.remind), (None, 10 + 3 * DAY_MS));
        b.later(b.remind);
        assert_eq!(b.remind, 10 + 10 * DAY_MS);
        b.sooner(20);
        assert_eq!(b.remind, 20 + 3 * DAY_MS);
        b.sooner(30);
        assert_eq!(b.remind, 20 + 3 * DAY_MS, "never put off");
        assert_eq!(b.due(u64::MAX), None, "nobody asked for them");
        let b = Backups::made(40);
        assert_eq!((b.last, b.remind), (Some(40), 40 + 30 * DAY_MS));
    }

    #[test]
    fn a_backup_is_due_each_day() {
        let day = |b: &Backups| b.daily.clone().unwrap();
        let key = BackupKey::new("p").unwrap();
        let of = |key: &BackupKey| DailyBackup::new("folder".as_ref(), key.clone(), 10);
        assert_ne!(
            of(&key).place,
            of(&key).place,
            "another device may write there"
        );
        let BackupPlace::File(file) = of(&key).place else {
            panic!("a folder was given");
        };
        let name = file.strip_prefix("folder").unwrap().to_str().unwrap();
        assert!(name.starts_with(Bucket::PREFIX) && name.ends_with(".clos"));
        assert_eq!(name.len(), "clos-backup-01234567.clos".len());
        let bucket = Bucket {
            endpoint: "https://s3.example.com/".into(),
            region: String::new(),
            name: "mine".into(),
            access_key: "id".into(),
            secret_key: "never shown".into(),
            object: "clos-backup-0a.clos".into(),
        };
        let place = BackupPlace::Bucket(Box::new(bucket));
        assert_eq!(place.shown(), "s3.example.com/mine/clos-backup-0a.clos");
        assert_eq!(
            format!("{place:?}"),
            format!("Bucket(Bucket({}))", place.shown())
        );
        assert_eq!(BackupPlace::File("a/b".into()).shown(), "a/b");
        let mut b = Backups {
            daily: Some(of(&key)),
            ..Backups::default()
        };
        assert_eq!(b.due(10), b.daily.as_ref());
        b.made_daily(DAY_MS);
        assert_eq!((b.last, b.remind), (Some(DAY_MS), 4 * DAY_MS));
        assert_eq!(b.due(DAY_MS), None);
        assert_eq!(b.due(2 * DAY_MS - 1), None);
        assert_eq!(b.due(2 * DAY_MS), b.daily.as_ref());
        assert_eq!(b.due(DAY_MS - 1), b.daily.as_ref(), "a clock put back");

        assert_eq!(day(&b).check, 10 + 7 * DAY_MS);
        b.later(6 * DAY_MS);
        assert_eq!(day(&b).check, 10 + 7 * DAY_MS, "not asked yet");
        let asked = day(&b).check;
        b.later(asked);
        assert_eq!(day(&b).check, asked + 7 * DAY_MS);
        b.daily.as_mut().unwrap().checked(5);
        assert_eq!(day(&b).check, 5 + 180 * DAY_MS);
    }

    #[test]
    fn a_volume_is_a_gain_of_at_most_one() {
        let gain = |volume| {
            let a = AlertSettings {
                volume,
                ..AlertSettings::default()
            };
            a.gain()
        };
        assert_eq!([0, 25, 100, 200].map(gain), [0.0, 0.25, 1.0, 1.0]);
    }

    #[test]
    fn a_lower_quality_sends_less() {
        use VideoQuality::*;
        let most = [Best, Medium, Low].map(VideoQuality::most);
        assert_eq!(most, [clos_proto::rate::MAX_VIDEO, 1_000_000, 300_000]);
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
    fn the_default_profile_is_a_clos_folder() {
        assert!(ClientConfig::default_data_dir().ends_with("clos"));
    }

    #[test]
    fn proxies_have_a_name_and_a_port() {
        let server = |address: &str| {
            let p = ProxySettings {
                address: address.into(),
                ..Default::default()
            };
            p.server().map(str::to_string)
        };
        for (typed, addr) in [
            ("proxy.corp:3128", "proxy.corp:3128"),
            (" http://10.0.0.1:80/ ", "10.0.0.1:80"),
            ("http://[::1]:8080", "[::1]:8080"),
        ] {
            assert_eq!(server(typed).as_deref(), Some(addr), "{typed}");
        }
        for wrong in [
            "",
            "proxy.corp",
            ":3128",
            "proxy:0",
            "proxy:65536",
            "::1:8080",
            "[]:8080",
            "[::1:8080",
            "https://proxy:443",
            "socks5://proxy:1080",
            "http://user:password@proxy:3128",
            "a proxy:3128",
            "a/proxy:3128",
            "user@proxy:3128",
            "a\u{7}proxy:3128",
            "proxy:3128/path",
        ] {
            assert_eq!(server(wrong), None, "{wrong}");
        }
    }
}
