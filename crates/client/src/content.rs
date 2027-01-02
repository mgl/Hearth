//! Plaintext application messages carried inside the E2E layers.
//!
//! What the relay carries is a sealed envelope ([`clos_crypto::seal`]): a
//! `DirectMessage` sealed to its recipient, or a `GroupMessage` sealed under
//! its group's key. Nothing tells the relay which of the two it is.

use crate::admins::{self, Admin};
use crate::api::{
    CallId, Command, ConvId, LARGE_GROUP, MsgId, Pin, Presence, Preview, Reply, Status,
};
use crate::commands::BotCommand;
use crate::delta::GroupDelta;
use crate::group::Wish;
use crate::parts::{Act, ActOn, Answer, Parts};
use crate::rights::{BotAccess, Channel, Role, RoleId, Room};
use clos_crypto::devices::SignedDevices;
use clos_crypto::media::MediaKey;
use clos_crypto::prims::{random, sha256};
use clos_crypto::sender_key::{GroupId, SenderKeyDistribution};
use clos_proto::{BlobId, IdentityKey, Pass};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Most people listed as gone from a group ([`GroupState::gone`]).
pub const MAX_GONE: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupState {
    pub id: GroupId,
    pub name: String,
    /// A small picture ([`crate::picture`]).
    pub picture: Option<Arc<Vec<u8>>>,
    /// Everyone who ever was an administrator, from the first to the last
    /// named: no administrator overrules those before them.
    pub admins: Vec<Admin>,
    pub members: Vec<IdentityKey>,
    /// Text channels, one of them at least for everyone.
    pub channels: Vec<Channel>,
    /// Voice rooms.
    pub rooms: Vec<Room>,
    pub roles: Vec<Role>,
    /// The members with roles, and theirs.
    pub holders: BTreeMap<IdentityKey, BTreeSet<RoleId>>,
    /// They do not come back, whoever adds them or whatever link they have.
    pub banned: Vec<IdentityKey>,
    /// The members that are bots, and what each reads.
    pub bots: Vec<BotAccess>,
    /// Who left since `era` last changed, by the start of their ID. They may
    /// still have the sender keys of the others, which only the secret taken
    /// when they left makes useless: they never get that one, for the group
    /// takes another if they come back.
    pub gone: Vec<[u8; 4]>,
    /// Another one when too many are gone to be listed: everyone then takes a
    /// new sender key.
    pub era: u32,
    /// Shared secret of the members: the key of the group's envelopes and of
    /// its calls, so the relay can link neither to the group.
    pub secret: [u8; 32],
    /// Seconds after which its messages disappear.
    pub lifetime: Option<u32>,
    /// What an invite link to the group has to show, if there is one.
    pub link: Option<[u8; 16]>,
    /// Whether who joins is given the last messages.
    pub past: bool,
}

impl GroupState {
    /// A new group, of which `admin` is the administrator.
    pub fn new(name: String, admin: IdentityKey, members: Vec<IdentityKey>) -> Self {
        Self {
            id: random(),
            name,
            picture: None,
            admins: vec![Admin {
                id: admin,
                changes: 1,
                active: true,
            }],
            members,
            channels: vec!["general".into()],
            rooms: vec!["general".into()],
            roles: Vec::new(),
            holders: BTreeMap::new(),
            banned: Vec::new(),
            bots: Vec::new(),
            gone: Vec::new(),
            era: 0,
            secret: random(),
            lifetime: None,
            link: None,
            past: true,
        }
    }

    /// The administrators, from the first named to the last.
    pub fn active(&self) -> impl Iterator<Item = &IdentityKey> {
        self.admins.iter().filter(|a| a.active).map(|a| &a.id)
    }

    /// The place of `id` among the administrators, if they are one.
    pub fn rank(&self, id: &IdentityKey) -> Option<usize> {
        admins::rank(&self.admins, id)
    }

    /// Whether `by`, an administrator, may name or remove `id`: anyone but
    /// themselves and the administrators named before them.
    pub fn overrules(&self, by: &IdentityKey, id: &IdentityKey) -> bool {
        let Some(rank) = self.rank(by) else {
            return false;
        };
        self.rank(id).is_none_or(|r| r > rank)
    }

    /// How many times `id` changed the group.
    pub fn changes_of(&self, id: &IdentityKey) -> u64 {
        admins::changes_of(&self.admins, id)
    }

    /// Tells it from any other state.
    pub fn hash(&self) -> [u8; 32] {
        sha256(&[&postcard::to_allocvec(self).expect("a group")])
    }

    /// Whether its members are too many for each to write to all the others
    /// (`engine/crowd.rs`).
    pub fn is_large(&self) -> bool {
        self.members.len() > LARGE_GROUP
    }

    /// Whether this state replaces `other`, of the same group.
    ///
    /// Two administrators may change a group at once, unaware of each other:
    /// everyone must then keep the same state, whatever the order in which
    /// they hear of the two. It is the one with more changes by the first
    /// administrator; with as many, by the second; and so on. A state made
    /// from another always replaces it. The administrator whose change is
    /// lost makes it again ([`crate::group::Group::redo`]).
    ///
    /// Two devices of one administrator may count the same: a hash decides.
    pub fn follows(&self, other: &Self) -> bool {
        match admins::compare(&self.admins, &other.admins) {
            Ordering::Equal => self.hash() > other.hash(),
            order => order == Ordering::Greater,
        }
    }

    /// Whether `from` may add `me` to this group, new to us: only an
    /// administrator, and only naming us.
    pub fn invites(&self, from: &IdentityKey, me: &IdentityKey) -> bool {
        self.rank(from).is_some() && self.members.contains(me)
    }

    /// Whether `from`, an administrator of `old`, may have made this state
    /// of it: those named before them are as they were, but that one who is
    /// no longer an administrator can be named again. What one of those did
    /// since is taken from that one alone, and this state waits for it
    /// ([`crate::group::Group::receive`]): nobody tells for another that they
    /// changed the group, or left the role.
    pub fn respects(&self, old: &Self, from: &IdentityKey) -> bool {
        admins::respects(&self.admins, &old.admins, from)
    }

    /// `who` left on their own. An administrator gives the role up first, by
    /// a change of their own ([`crate::group::GroupEdit::Admin`]): one who did
    /// not stays, for nobody does it for them.
    pub fn depart(&mut self, who: &IdentityKey) -> bool {
        if self.rank(who).is_some() {
            return false;
        }
        let before = self.members.len();
        self.members.retain(|m| m != who);
        self.holders.remove(who);
        self.bots.retain(|b| b.id != *who);
        self.members.len() < before
    }

    /// `who` is out, and may come back.
    pub fn part_from(&mut self, who: &IdentityKey) {
        self.secret = random();
        self.gone.push(start_of(who));
        if self.gone.len() > MAX_GONE {
            self.gone.clear();
            self.era += 1;
        }
    }

    /// `who` comes in. If it is not for the first time, the group takes
    /// another secret.
    pub fn let_back_in(&mut self, who: &IdentityKey) {
        let before = self.gone.len();
        self.gone.retain(|g| *g != start_of(who));
        if self.gone.len() < before {
            self.secret = random();
        }
    }

    /// The first member but `who`: a bot if there is nobody else.
    pub fn heir(&self, who: &IdentityKey) -> Option<IdentityKey> {
        let others = || self.members.iter().filter(|m| *m != who);
        let person = others().find(|m| self.bot(m).is_none());
        person.or_else(|| others().next()).copied()
    }

    /// Whether it changed anything. A bot that takes the group over is one no
    /// more: nobody is left to say what it reads.
    pub fn set_admin(&mut self, id: IdentityKey, active: bool) -> bool {
        self.bots.retain(|b| !active || b.id != id);
        admins::set(&mut self.admins, id, active)
    }

    /// The state as told to a member who was just removed: enough to learn
    /// it, but not the group's new secret, nor who is there.
    pub fn for_removed(&self) -> Self {
        let active: Vec<_> = self.active().copied().collect();
        Self {
            id: self.id,
            admins: self.admins.clone(),
            secret: [0; 32],
            ..Self::new(self.name.clone(), active[0], active)
        }
    }
}

/// How someone is listed among those who are gone. Another may have the same:
/// the group then takes a new secret for nothing.
fn start_of(who: &IdentityKey) -> [u8; 4] {
    *who.first_chunk().expect("it is longer")
}

/// A part of a file: where its ciphertext is on the relay, and the key to
/// open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub blob: BlobId,
    pub key: [u8; 32],
}

/// An attachment: its parts, and what the recipient shows before downloading
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// In order: all but the last of `transfer::PART` bytes.
    pub parts: Vec<Part>,
    /// Bytes before encryption.
    pub size: u64,
    pub name: String,
    pub mime: String,
    /// Pixels, for images.
    pub dims: Option<(u32, u32)>,
    /// Length of a voice message, as the sender recorded it.
    pub duration_ms: Option<u32>,
}

impl FileRef {
    /// What tells it from other files: its first blob.
    pub fn id(&self) -> BlobId {
        self.parts.first().map_or([0; 16], |p| p.blob)
    }
}

/// What someone says: text, a file, or a file with a caption.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: MsgId,
    pub ts: u64,
    pub body: String,
    /// What it answers, in the same conversation.
    pub reply: Option<Reply>,
    pub file: Option<FileRef>,
    /// Seconds after which whoever has it forgets it.
    pub lifetime: Option<u32>,
    /// Of a bot: from anyone else, they are not shown.
    pub parts: Option<Parts>,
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
            parts: None,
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
    /// `at`, by the clock of who does it.
    Pin {
        on: bool,
        at: u64,
    },
    /// Its author saw what its link leads to.
    Preview(Preview),
    /// Its author, a bot, has another text and other parts for it.
    Parts {
        body: String,
        parts: Option<Parts>,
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
    /// Ours, until the other device has it, unless its person is a stranger.
    pub pass: Option<Pass>,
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
        picture: Option<Arc<Vec<u8>>>,
        status: Option<Status>,
    },
    /// We read these messages of theirs, in this group or between us.
    Read {
        group: Option<GroupId>,
        ids: Vec<MsgId>,
    },
    /// What we say of ourselves changed.
    Status(Option<Status>),
    /// The key of the [`Beat`]s we will send this device, and the first one.
    Presence {
        key: [u8; 32],
        beat: Beat,
    },
    /// Who we are, for the members of a group who may not know us.
    Member {
        group: GroupId,
        name: String,
        picture: Option<Arc<Vec<u8>>>,
        status: Option<Status>,
        /// We are new there: they are to answer with who they are.
        hello: bool,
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
    /// Full group state, only accepted from an administrator.
    GroupState(GroupState),
    GroupLeave {
        group: GroupId,
    },
    /// Asks an administrator to let us in, with what the invite link had.
    Join {
        group: GroupId,
        link: [u8; 16],
    },
    /// The link is no longer good, or the group is full.
    JoinRefused {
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
        /// Not the same for each participant: see [`MediaKey`].
        key: MediaKey,
    },
    /// The voice room of a group we are in, if any (E2E, so the relay can't
    /// link rooms to groups).
    VoicePresence {
        group: GroupId,
        room: Option<String>,
    },
    /// We were added to this group by a contact, and let nobody do so: we are
    /// not in it.
    NotJoining {
        group: GroupId,
    },
    /// A message that comes from another conversation.
    Forwarded(Message),
    /// We remove this member, as a moderator ([`GroupState::moderates`]). The
    /// first administrator to hear of it changes the state of the group.
    Expel {
        group: GroupId,
        member: IdentityKey,
        ban: bool,
    },
    /// What was said in a group before they joined, from who let them in.
    Past {
        group: GroupId,
        messages: Vec<Said>,
    },
    /// We are a bot, and these are its commands.
    Bot(Vec<BotCommand>),
    /// What a member says in a group to a bot that does not read the rest.
    ToBot {
        group: GroupId,
        content: GroupContent,
    },
    /// An administrator changed a group, and gave it another secret.
    GroupChanged(GroupDelta),
    /// We cannot follow what they changed in this group: they are to send it
    /// whole.
    WhichGroup {
        group: GroupId,
    },
    /// Who the members of a large group are, for one who joins it.
    Cards {
        group: GroupId,
        cards: Vec<Card>,
    },
    /// What we do with the parts of a message of theirs, as they are a bot;
    /// in this group, or between us.
    Act {
        group: Option<GroupId>,
        on: ActOn,
        act: Act,
    },
    /// We are a bot, and got what they did (`None`), or answer it.
    Answer {
        on: ActOn,
        answer: Option<Answer>,
    },
    /// We are a bot, and ask the administrators of this group for this.
    Wish {
        group: GroupId,
        wish: Wish,
    },
}

/// How a member of a group is called, from an administrator whom they told
/// (`engine/crowd.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub id: IdentityKey,
    pub name: String,
    /// Those of a bot.
    pub commands: Option<Vec<BotCommand>>,
}

/// A message of a group, as one member tells it to another who was not there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Said {
    pub from: IdentityKey,
    pub channel: String,
    /// It lives for as long as it had left.
    pub message: Message,
    pub edited: bool,
    pub reactions: Vec<(String, Vec<IdentityKey>)>,
    pub pin: Option<Pin>,
    pub preview: Option<Preview>,
    pub forwarded: bool,
}

/// What a device tells another as a signal: gone if nobody is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Word {
    Beat(Beat),
    /// Its user is typing.
    Typing {
        /// By the clock of the sender: each comes after the one before.
        at: u64,
        /// The group, if it is not to us alone, and what tells its channel.
        place: Option<(GroupId, [u8; 8])>,
    },
}

/// What tells a channel among those of a group, whatever its length.
pub fn channel_tag(channel: &str) -> [u8; 8] {
    *sha256(&[channel.as_bytes()]).first_chunk().expect("longer")
}

/// Whether a device is online, all of the same length once encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beat {
    /// By the clock of the sender: a later one replaces it.
    pub at: u64,
    pub presence: Presence,
    /// They are to say whether they are there too.
    pub ask: bool,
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
    /// It entered a voice room of a group, or left it.
    Voice {
        group: GroupId,
        room: Option<String>,
    },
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
    /// It removed this member of a group, as a moderator.
    Expelled { group: GroupId, member: IdentityKey },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GroupContent {
    Message {
        channel: String,
        message: Message,
    },
    Change {
        id: MsgId,
        change: Change,
    },
    /// A message that comes from another conversation.
    Forwarded {
        channel: String,
        message: Message,
    },
    /// These messages of others are deleted, by whoever may
    /// ([`GroupState::moderates`]).
    Remove {
        ids: Vec<MsgId>,
    },
    /// An administrator changed the group, which keeps its secret.
    Changed(Box<GroupDelta>),
    /// Who we are, in a large group.
    Member {
        name: String,
        picture: Option<Arc<Vec<u8>>>,
        status: Option<Status>,
        /// Those of a bot.
        commands: Option<Vec<BotCommand>>,
    },
    /// What we say of ourselves changed.
    Status(Option<Status>),
    /// Who some members are, from an administrator.
    Cards(Vec<Card>),
    /// The voice room we are in, if any.
    Voice(Option<String>),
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
            | DirectContent::Act { .. }
            | DirectContent::Answer { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    static ANN: LazyLock<IdentityKey> = LazyLock::new(random);
    static BOB: LazyLock<IdentityKey> = LazyLock::new(random);
    static EVE: LazyLock<IdentityKey> = LazyLock::new(random);

    fn admin(id: IdentityKey, changes: u64, active: bool) -> Admin {
        Admin {
            id,
            changes,
            active,
        }
    }

    /// A group of the three, with these administrators.
    fn state(admins: &[Admin]) -> GroupState {
        GroupState {
            admins: admins.to_vec(),
            ..GroupState::new("team".into(), *ANN, vec![*ANN, *BOB, *EVE])
        }
    }

    #[test]
    fn a_group_is_large_past_a_hundred() {
        let mut state = state(&[]);
        state.members = vec![*ANN; LARGE_GROUP];
        assert!(!state.is_large());
        state.members.push(*BOB);
        assert!(state.is_large());
    }

    #[test]
    fn a_removed_member_learns_the_state_but_not_the_secret() {
        let state = GroupState {
            link: Some([5; 16]),
            ..state(&[admin(*ANN, 7, true)])
        };
        let told = state.for_removed();
        assert_eq!((told.secret, told.link), ([0; 32], None));
        assert_eq!((&told.admins, told.id), (&state.admins, state.id));
        assert_eq!(told.members, [*ANN], "nor who is there");
    }

    #[test]
    fn only_an_administrator_adds_us_to_a_group() {
        let state = state(&[admin(*ANN, 1, true), admin(*BOB, 1, false)]);
        assert!(state.invites(&ANN, &EVE));
        assert!(!state.invites(&EVE, &EVE), "a member");
        assert!(!state.invites(&BOB, &EVE), "no longer one");
        assert!(!state.invites(&ANN, &[5; 32]), "not naming us");
    }

    #[test]
    fn the_changes_of_the_first_administrators_count_first() {
        let of = |ann, bob: Option<u64>| {
            let bob = bob.map(|n| admin(*BOB, n, true));
            state(&[vec![admin(*ANN, ann, true)], bob.into_iter().collect()].concat())
        };
        let order = [of(1, None), of(1, Some(0)), of(1, Some(9)), of(2, None)];
        for (i, a) in order.iter().enumerate() {
            for (j, b) in order.iter().enumerate() {
                assert_eq!(a.follows(b), i > j, "{i} {j}");
            }
        }
        assert_eq!(
            (order[2].changes_of(&BOB), order[2].changes_of(&EVE)),
            (9, 0)
        );
    }

    #[test]
    fn an_administrator_overrules_those_named_after_them() {
        let s = state(&[
            admin(*ANN, 1, true),
            admin(*EVE, 1, false),
            admin(*BOB, 1, true),
        ]);
        assert!(s.overrules(&ANN, &BOB) && !s.overrules(&BOB, &ANN));
        assert!(s.overrules(&BOB, &EVE) && !s.overrules(&EVE, &BOB));
        assert!(!s.overrules(&ANN, &ANN));
        assert_eq!(s.active().collect::<Vec<_>>(), [&*ANN, &*BOB]);
    }

    #[test]
    fn those_named_before_are_as_they_were_for_who_comes_after() {
        let old = state(&[admin(*ANN, 4, true), admin(*BOB, 1, true)]);
        let new = |ann: Admin| state(&[ann, admin(*BOB, 2, true)]);
        assert!(new(admin(*ANN, 4, true)).respects(&old, &BOB));
        // what she did, she alone tells
        assert!(!new(admin(*ANN, 5, true)).respects(&old, &BOB));
        assert!(!new(admin(*ANN, 5, false)).respects(&old, &BOB));
        assert!(!new(admin(*ANN, 3, true)).respects(&old, &BOB));
        assert!(!new(admin(*ANN, 4, false)).respects(&old, &BOB));
        assert!(!new(admin(*EVE, 9, true)).respects(&old, &BOB));
        assert!(!state(&[]).respects(&old, &BOB));
        assert!(!old.respects(&old, &EVE), "a member");
        let demoted = state(&[
            admin(*ANN, 5, true),
            admin(*EVE, 1, false),
            admin(*BOB, 2, true),
        ]);
        let old = state(&[
            admin(*ANN, 4, true),
            admin(*EVE, 1, true),
            admin(*BOB, 1, true),
        ]);
        assert!(!demoted.respects(&old, &BOB), "Ann did, and Bob tells");
        assert!(demoted.respects(&old, &ANN));
        let without = state(&[admin(*ANN, 4, false), admin(*BOB, 1, true)]);
        assert!(new(admin(*ANN, 4, true)).respects(&without, &BOB), "again");
        let alone = state(&[admin(*ANN, 5, true)]);
        assert!(alone.respects(&old, &ANN));
    }

    #[test]
    fn nobody_leaves_for_an_administrator() {
        let mut s = state(&[admin(*ANN, 4, true), admin(*BOB, 1, true)]);
        let first = s.clone();
        assert!(!s.depart(&[9; 32]) && !s.depart(&ANN) && !s.depart(&BOB));
        assert_eq!(s, first);
        assert!(s.depart(&EVE) && s.members == [*ANN, *BOB]);
        // once he gave the role up
        assert!(s.set_admin(*BOB, false));
        assert!(s.depart(&BOB) && s.members == [*ANN]);
        assert_eq!(s.admins, [admin(*ANN, 4, true), admin(*BOB, 1, false)]);
        assert!(
            !s.set_admin(*EVE, false) && s.admins.len() == 2,
            "never one"
        );
    }

    #[test]
    fn a_bot_that_goes_or_runs_the_group_is_none_there_any_more() {
        let bots = |s: &GroupState| s.bots.iter().map(|b| b.id).collect::<Vec<_>>();
        let mut s = state(&[admin(*ANN, 1, true)]);
        s.bots = [*BOB, *EVE].map(BotAccess::limited).to_vec();
        s.set_admin(*BOB, false);
        assert_eq!(bots(&s), [*BOB, *EVE]);
        assert_eq!(s.heir(&ANN), Some(*BOB), "nobody else is there");
        assert!(s.depart(&BOB));
        assert_eq!(bots(&s), [*EVE]);

        let mut s = state(&[admin(*ANN, 1, true)]);
        s.bots = [*BOB, *EVE].map(BotAccess::limited).to_vec();
        s.set_admin(*BOB, true);
        assert_eq!(bots(&s), [*EVE]);
    }
}
