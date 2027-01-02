//! Wire protocol shared by the Clos relay server and clients.
//!
//! The server is an *untrusted* relay: everything it routes is end-to-end
//! encrypted by the clients, then sealed again so that the relay sees
//! neither the sender's identity nor the session or group headers. What it
//! learns is routing metadata: which connection sends an opaque payload to
//! which identities, and which connections share a call room. It does not
//! keep the sender of a queued message.
//!
//! Transport: QUIC (TLS 1.3). One bidirectional stream carries length-prefixed
//! postcard frames ([`ClientMsg`] / [`ServerMsg`]); call media travels as
//! unreliable QUIC datagrams ([`media`]).

pub mod frame;
pub mod lists;
pub mod media;
#[cfg(feature = "quic")]
pub mod quic;
pub mod rate;
pub mod record;
#[cfg(feature = "tcp")]
pub mod tcp;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;

/// Who someone is: a point of the curve of Ed25519 made from their whole
/// [`PublicKey`] (computed by `clos_crypto::identity`), so that it stands
/// for that key as a hash would. There are no accounts: a key pair generated
/// locally *is* the user.
pub type IdentityKey = [u8; 32];
/// Opaque, random call room identifier (unguessable, chosen by clients).
pub type RoomId = [u8; 16];
/// A member of a room, as the relay knows it.
pub type MemberId = [u8; 32];
/// What tells the relay that a sender is no stranger to the recipient: drawn
/// at random by the recipient, who gives the same to all their contacts, so
/// that it does not tell one from another. A stranger's messages have a small
/// place of their own in the queue: they cannot fill it.
pub type Pass = [u8; 16];

/// What a sealed payload holds for one of its recipients alone, beside what
/// all of them get. In a group, it proves to each who wrote
/// (`clos_crypto::sender_key`); random otherwise, so that the relay does not
/// tell a group from someone alone.
pub type Tag = [u8; 16];

/// To whom something goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Recipient {
    pub who: IdentityKey,
    /// Theirs, if they gave it to us.
    pub pass: Option<Pass>,
    /// Whether to wake their device if it is away ([`WakeAddress`]): only
    /// with their pass.
    pub wake: bool,
    /// Handed to them with the payload, and to nobody else.
    pub tag: Tag,
}

impl From<IdentityKey> for Recipient {
    fn from(who: IdentityKey) -> Self {
        Self {
            who,
            pass: None,
            wake: false,
            tag: [0; 16],
        }
    }
}

/// The key a relay signs with when it asks a push service to wake a device:
/// an uncompressed P-256 point. The service takes no other for an address
/// made with it (RFC 8292).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeKey(#[serde(with = "BigArray")] pub [u8; 65]);

impl std::fmt::Debug for WakeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WakeKey({:02x?}..)", &self.0[1..5])
    }
}

/// Where a push service reaches a device that is away, as the system of the
/// device gave it: a Web Push subscription (RFC 8030).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeAddress {
    /// At most [`MAX_WAKE_URL`] bytes.
    pub url: String,
    /// What is sent there is sealed for these (RFC 8291).
    pub key: WakeKey,
    pub auth: [u8; 16],
}

impl std::fmt::Debug for WakeAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // whoever has the rest could wake the device
        let host = self.url.split('/').nth(2).unwrap_or_default();
        write!(f, "WakeAddress({host}..)")
    }
}

/// The longest address of a push service.
pub const MAX_WAKE_URL: usize = 1024;

/// An attachment stored on the relay: random, chosen by the relay. Whoever
/// knows it can download the blob, which is end-to-end ciphertext.
pub type BlobId = [u8; 16];

/// Version 14: passes ([`Pass`]). Version 18: the name of a relay.
/// Version 19: read receipts, pinned messages and quotes. Version 21: relays
/// wake the devices that are away ([`WakeAddress`]). Version 22: IDs
/// are points of a curve, and a [`Record`] is kept where its writer says.
/// Version 23: roles, restricted channels, voice rooms and moderation in
/// groups. Version 24: bots. Version 25: each recipient of a group message gets
/// their own [`Tag`], and a group is told what changed in it. Version 26: cards,
/// buttons, menus and forms of bots, and roles that they give. Version 27:
/// relays say how they do ([`Health`]). Version 28: private relays
/// ([`Outside`]). Version 29: voices and videos in two versions
/// ([`media::Version`]), and the recipients of a message are named once for a
/// connection ([`ClientMsg::SendAgain`]). Version 30: the ML-KEM secret of a
/// ratchet is tied to its exchange, the two devices of a link make keys for
/// the copy of a profile, and the code of a request to join
/// ([`short_code`]) has sixteen characters.
pub const PROTOCOL_VERSION: u16 = 31;
/// The longest name, and note, of someone who asks to join a private relay, in
/// characters.
pub const MAX_ASKER_NAME: usize = 48;
pub const MAX_ASKER_NOTE: usize = 300;
/// How long an anonymous connection has to show that it is a member's, in
/// seconds.
pub const ENTRY_GRACE_SECS: u64 = 60;
/// The most members in one [`ServerMsg::Members`]: it fits a frame.
pub const MEMBERS_PAGE: usize = 100;
/// The most devices that someone names in [`ClientMsg::MyDevices`]: all of
/// theirs, and the address of a link code.
pub const MAX_OWN_DEVICES: usize = 16;
/// The longest name of a relay, in characters.
pub const MAX_RELAY_NAME: usize = 48;
/// What every client says it speaks over QUIC, as a browser on a web site
/// does. It goes in clear, so it names nothing.
pub const ALPN: &[u8] = b"h3";
/// The same over TCP, where the first tells the apps from the WebSocket of a
/// browser: the relay takes it if it is offered.
pub const TCP_ALPN: [&[u8]; 2] = [b"h2", b"http/1.1"];
/// Domain-separation label for the TLS exporter used as auth channel binding.
pub const AUTH_EXPORTER_LABEL: &[u8] = b"EXPORTER-hearth-auth-v1";
pub const AUTH_SIGN_CONTEXT: &[u8] = b"hearth-auth-v2";
/// Signature context for browser (WebTransport) sessions, which have no TLS exporter.
pub const AUTH_WEB_CONTEXT: &[u8] = b"hearth-web-auth-v2";
/// Path of the WebTransport endpoint on the relay.
pub const WEB_PATH: &str = "/clos";

/// Seconds without a packet from the relay after which a client's QUIC sends
/// one, to keep the way open: most of the routers between them forget a UDP
/// flow after 30 s. The relay answers, so nothing else goes on a connection
/// that has nothing to say: eight packets a minute.
pub const KEEP_ALIVE_SECS: u64 = 15;
/// The same for the relay, which so leaves it to the client: later than
/// [`KEEP_ALIVE_SECS`], and than the pings of those that have no QUIC of their
/// own to tell them how far the relay is, but before [`IDLE_SECS`].
pub const RELAY_KEEP_ALIVE_SECS: u64 = 25;
/// Seconds of silence after which a connection is over.
pub const IDLE_SECS: u64 = 30;
/// The size of the only packet that looks for how large they may be, in bytes
/// of UDP: what Ethernet carries over IPv6. Quinn looks for it with four by
/// default, 5.6 kB each way for each connection. With a step this large it
/// starts from the top, and tries [`MTU_STEP`] less than half-way if that one
/// is lost.
pub const MTU_TOP: u16 = 1452;
pub const MTU_STEP: u16 = 127;
/// The smallest packets that QUIC may be told to keep to, in bytes of UDP.
pub const SMALLEST_PACKETS: u16 = 1200;

/// Max size of a single control frame on the wire.
pub const MAX_FRAME: usize = 256 * 1024;
/// Max size of an end-to-end encrypted payload relayed by the server.
pub const MAX_PAYLOAD: usize = 128 * 1024;
/// Max size of the payload of a [`ClientMsg::Signal`].
pub const MAX_SIGNAL: usize = 1024;
/// Max number of recipients for one fan-out send.
pub const MAX_RECIPIENTS: usize = 256;
/// What a relay counts for each recipient of a message besides its payload.
pub const MESSAGE_COST: usize = 256;
/// The most that one [`ClientMsg::Send`] of our apps costs its relay, with a
/// payload for each recipient: half of what a relay takes in one go.
pub const SEND_COST: usize = 4 * 1024 * 1024;

/// How many recipients a payload of `len` bytes goes to at once: a message to
/// more takes several [`ClientMsg::Send`].
pub fn recipients_at_once(len: usize) -> usize {
    (SEND_COST / (len + MESSAGE_COST)).clamp(1, MAX_RECIPIENTS)
}

/// Max number of one-time prekeys stored per identity.
pub const MAX_ONE_TIME_PREKEYS: usize = 200;
/// Max participants in a call room.
pub const MAX_ROOM_SIZE: usize = 32;
/// Bytes per blob chunk on the wire (the last chunk of a blob may be shorter).
pub const BLOB_CHUNK: usize = 64 * 1024;
/// Largest blob a relay accepts (a 100 MiB file, sealed). Relays may set a
/// lower limit.
pub const MAX_BLOB: u64 = 100 * 1024 * 1024 + 64 * 1024;

/// Largest file the apps send or accept, in as many blobs as it takes: the
/// list of them still fits a message. Relays set a lower limit.
pub const MAX_FILE: u64 = 64 << 30;

/// Whether a payload of `len` bytes may be sent at all ([`MAX_PAYLOAD`]).
pub fn payload_fits(len: usize) -> bool {
    len <= MAX_PAYLOAD
}

/// Bytes of a blob that one [`Token`] pays for.
pub const TOKEN_BYTES: u64 = 1024 * 1024;
/// Most tokens in one [`ClientMsg::GetTokens`]: more than the largest blob
/// takes.
pub const TOKEN_BATCH: usize = 128;

/// Tokens a blob of `size` bytes takes.
pub fn blob_tokens(size: u64) -> usize {
    size.div_ceil(TOKEN_BYTES) as usize
}

/// Chunks of a blob of `size` bytes.
pub fn blob_chunks(size: u64) -> u32 {
    size.div_ceil(BLOB_CHUNK as u64) as u32
}

/// Length of chunk `index` of a blob of `size` bytes (0 past the end).
pub fn blob_chunk_len(size: u64, index: u32) -> usize {
    let start = u64::from(index) * BLOB_CHUNK as u64;
    size.saturating_sub(start).min(BLOB_CHUNK as u64) as usize
}

/// Where the relay keeps a [`Record`].
pub type RecordSlot = [u8; 32];
/// Bytes of a record's data: all have the same size, whatever they hold.
pub const RECORD_LEN: usize = 4412;
const RECORD_CONTEXT: &[u8] = b"hearth-record-v3";

/// Something the relay keeps for whoever knows where it is: the sealed list
/// of the devices of an identity (`clos_crypto::devices`). The relay can
/// tell neither what it holds nor whose it is. Its place follows from its
/// writer (`clos_crypto::devices::verify_record`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Ed25519 key of the only one who may write there, made from the ID
    /// without telling it. A quantum computer could write there too, which
    /// the relay can anyway: the list inside is signed by its root.
    pub writer: [u8; 32],
    /// Only a higher one replaces it.
    pub version: u64,
    /// [`RECORD_LEN`] bytes.
    pub data: Vec<u8>,
    /// By `writer`, over [`Record::message`].
    #[serde(with = "BigArray")]
    pub sig: [u8; 64],
}

impl Record {
    /// What its writer signs.
    pub fn message(&self) -> Vec<u8> {
        let version = self.version.to_be_bytes();
        [RECORD_CONTEXT, &version, &self.data].concat()
    }
}

/// ML-KEM-768 encapsulation key.
pub const KEM_PUBLIC: usize = 1184;
/// ML-KEM-768 ciphertext.
pub const KEM_CIPHERTEXT: usize = 1088;

/// ML-DSA-44 public key.
pub const DSA_PUBLIC: usize = 1312;
/// An Ed25519 signature, then an ML-DSA-44 one, of the same message.
pub const SIGNATURE: usize = 64 + 2420;

/// The keys that sign for an identity: a signature needs both.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKey {
    pub ed: [u8; 32],
    #[serde(with = "BigArray")]
    pub dsa: [u8; DSA_PUBLIC],
    /// Whom they belong to, for the keys of a device: a hash that says
    /// nothing to those who do not know (`clos_crypto::devices`). Zeros
    /// for others.
    pub owner: [u8; 32],
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PublicKey({:02x?}..)", &self.ed[..4])
    }
}

/// By the holder of a [`PublicKey`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature(#[serde(with = "BigArray")] pub [u8; SIGNATURE]);

impl std::fmt::Debug for Signature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Signature({:02x?}..)", &self.0[..4])
    }
}

/// The signed prekey: an X25519 key and an ML-KEM-768 key, which make the
/// key agreement hybrid (PQXDH), under one identity signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedPrekey {
    pub id: u32,
    pub key: [u8; 32],
    #[serde(with = "BigArray")]
    pub kem: [u8; KEM_PUBLIC],
    pub sig: Signature,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneTimePrekey {
    pub id: u32,
    pub key: [u8; 32],
}

/// Public key material needed to start a session with someone offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrekeyBundle {
    /// Its hash is the identity asked for.
    pub key: PublicKey,
    pub signed_prekey: SignedPrekey,
    pub one_time: Option<OneTimePrekey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First frame: `key`, whose hash is the identity that signs in. `sig`
    /// covers
    /// `AUTH_SIGN_CONTEXT || tls_exporter(AUTH_EXPORTER_LABEL, 32)`, which binds
    /// the proof of key possession to this very TLS session (no replay, no relay).
    Hello {
        version: u16,
        key: Box<PublicKey>,
        sig: Box<Signature>,
    },
    /// By the identity that signed in.
    PublishBundle {
        key: Box<PublicKey>,
        signed_prekey: Box<SignedPrekey>,
        /// In place of any other we had.
        pass: Pass,
        /// Where to wake us when we are away, in place of any other.
        /// [`ErrorCode::NoWaking`] if the relay does not reach it: it keeps
        /// the rest.
        wake: Option<Box<WakeAddress>>,
    },
    /// Once we have a bundle there.
    UploadOneTime {
        keys: Vec<OneTimePrekey>,
    },
    FetchBundle {
        req: u32,
        identity: IdentityKey,
    },
    /// Fan-out an opaque E2E payload. The server queues it for offline
    /// recipients. It is sent once one of them gets it: a queue that is full
    /// does not keep it from the others. The relay keeps `to` for the next
    /// messages of the connection ([`ClientMsg::SendAgain`]).
    Send {
        req: u32,
        to: Vec<Recipient>,
        #[serde(with = "serde_bytes")]
        payload: Vec<u8>,
    },
    /// Acknowledge (and delete from the server queue) delivered messages.
    Ack {
        ids: Vec<u64>,
    },
    /// Enter a call's room as `member`, a name for this call only, which
    /// tells the other members who we are and the relay nothing. It is
    /// passed on in [`ServerMsg::RoomPeers`]; `seat` is not: whoever joins
    /// with it again takes our place, as we do after a lost connection.
    JoinRoom {
        room: RoomId,
        member: MemberId,
        seat: [u8; 16],
    },
    LeaveRoom,
    Ping {
        t: u64,
    },
    /// Browser sessions only, first frame: ask for an authentication nonce.
    Challenge,
    /// Browser sessions only, answer to [`ServerMsg::Challenge`]. `sig` covers
    /// [`web_auth_message`]: the relay's fresh nonce plus a binding to the relay the
    /// browser actually authenticated, so a malicious relay cannot replay it elsewhere.
    WebHello {
        version: u16,
        key: Box<PublicKey>,
        binding: WebBinding,
        sig: Box<Signature>,
    },
    /// Most our downlink can currently take in the room we are in, b/s on
    /// the wire, measured from the one-way delay of the media the relay
    /// forwards (see [`media::stamp`]); [`rate::MAX_WIRE`] when nothing
    /// limits it. The relay caps the senders accordingly
    /// ([`ServerMsg::RateCap`]).
    DownlinkBudget {
        bps: u32,
    },
    /// Reserve a blob of `size` bytes (end-to-end ciphertext of an
    /// attachment), paid with [`blob_tokens`] tokens, answered by
    /// [`ServerMsg::BlobCreated`]. Who knows its id may write it, until it
    /// is complete.
    BlobCreate {
        req: u32,
        size: u64,
        tokens: Vec<Token>,
    },
    /// Chunk `index` of a blob being uploaded, in order, each
    /// [`BLOB_CHUNK`] bytes but the last ([`blob_chunk_len`]). Answered by
    /// [`ServerMsg::BlobStored`]; a chunk sent again is acknowledged again.
    BlobPut {
        req: u32,
        blob: BlobId,
        index: u32,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// Chunk `index` of a complete blob, answered by [`ServerMsg::BlobData`].
    BlobGet {
        req: u32,
        blob: BlobId,
        index: u32,
    },
    /// First frame of a connection that stays anonymous: no identity, so
    /// the relay cannot tell who sends what. [`ClientMsg::Send`],
    /// [`ClientMsg::Signal`], [`ClientMsg::FetchBundle`], [`ClientMsg::GetTokenKey`], records, the
    /// blob messages and calls go over such a connection only, and it carries
    /// nothing else but [`ClientMsg::Ping`]: anything on the wrong kind of
    /// connection is refused with [`ErrorCode::BadRequest`]. Answered by a
    /// [`ServerMsg::Welcome`] with nothing in it.
    /// A private relay wants an `entry` ([`ServerMsg::Entry`]).
    Anonymous {
        version: u16,
        entry: Option<Token>,
    },
    /// Grant this identity upload tokens, at most [`TOKEN_BATCH`]: blinded
    /// nonces, answered by [`ServerMsg::Tokens`].
    GetTokens {
        req: u32,
        blinded: Vec<[u8; 32]>,
    },
    /// The key that tokens are made with at present, answered by
    /// [`ServerMsg::TokenKey`]. Asked anonymously, so that the relay cannot
    /// have one for each client.
    GetTokenKey {
        req: u32,
    },
    /// Keep `record` in the slot of its writer, in place of an older one;
    /// answered by [`ServerMsg::RecordStored`]. A slot not used yet takes a
    /// token.
    PutRecord {
        req: u32,
        record: Box<Record>,
        token: Option<Token>,
    },
    /// What `slot` holds, answered by [`ServerMsg::Record`].
    GetRecord {
        req: u32,
        slot: RecordSlot,
    },
    /// Hand an opaque E2E payload, of at most [`MAX_SIGNAL`] bytes, to those
    /// of `to` who are connected, as [`ServerMsg::Signal`]. The relay keeps
    /// nothing for the others, and does not say who got it. It takes the
    /// [`Pass`] of each.
    Signal {
        to: Vec<Recipient>,
        #[serde(with = "serde_bytes")]
        payload: Vec<u8>,
    },
    /// Whether we look at the videos of the room we are in, as one does on
    /// joining it. Without us, their pictures no longer come; the sound of a
    /// screen still does.
    WatchVideos(bool),
    /// On an anonymous connection: we are a member, one that the relay cannot
    /// tell from the others. In answer to [`ServerMsg::Entry`].
    Enter {
        token: Token,
    },
    /// Grant this member entry tokens, at most [`TOKEN_BATCH`], answered by
    /// [`ServerMsg::Tokens`]: each opens one anonymous connection.
    GetEntries {
        req: u32,
        blinded: Vec<[u8; 32]>,
    },
    /// Ask the operators of a private relay to let us in. They read both.
    AskToJoin {
        name: String,
        note: String,
    },
    /// A member vouches for us: we have what they told the hash of in
    /// [`ClientMsg::MyDevices`].
    Vouched {
        ticket: [u8; 32],
    },
    /// The other devices of this member, in place of any that they named
    /// before, and the SHA-256 of a ticket for one whose identity they do not
    /// know yet.
    MyDevices {
        devices: Vec<IdentityKey>,
        ticket: Option<[u8; 32]>,
    },
    /// By an operator: who asks to join, or who was let in or not, from the
    /// one after `after` on. Answered by [`ServerMsg::Members`].
    GetMembers {
        req: u32,
        after: Option<IdentityKey>,
    },
    /// By an operator; answered by [`ServerMsg::Decided`].
    Decide {
        req: u32,
        who: IdentityKey,
        what: Decision,
    },
    /// By an operator: no to all those who wait, after a flood of requests.
    /// Answered by [`ServerMsg::Decided`].
    RefuseAll {
        req: u32,
    },
    /// A [`ClientMsg::Send`] to the recipients of an earlier one of this
    /// connection, whose `req` was `list`, with a tag for each in the same
    /// order ([`lists`]). [`ErrorCode::NotFound`] if the relay no longer has
    /// that list: the message is to be sent with its recipients.
    SendAgain {
        req: u32,
        list: u32,
        tags: Vec<Tag>,
        #[serde(with = "serde_bytes")]
        payload: Vec<u8>,
    },
    /// How high we show the videos of members of the room we are in, in
    /// pixels of the screen: the tallest, for who shows a camera and a screen.
    /// 0: not at all, and its pictures no longer come; the sound of a screen
    /// still does. A member that is not named is shown as large as can be. Each
    /// list replaces the one before, and names [`MAX_ROOM_SIZE`] members at
    /// most. The relay gives a small one no more than it is worth
    /// ([`rate::worth`]): the light version, when there are two.
    VideoSizes(Vec<(MemberId, u16)>),
}

/// What an operator of a private relay does with someone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Accept,
    /// Not let in, or no more.
    Refuse,
    /// Let in, and may decide too.
    Operator,
}

/// Where someone stands at a private relay that does not let them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outside {
    /// They may ask.
    Unknown,
    /// They asked.
    Waiting,
    Refused,
    /// Too many ask: later.
    Crowded,
}

/// Someone, as the operators of a private relay see them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    /// Of the device they asked with.
    pub id: IdentityKey,
    /// What they wrote, empty if they were there before the relay was private.
    pub name: String,
    pub note: String,
    /// When they asked, or came, ms.
    pub since: u64,
    pub standing: Standing,
    /// Their other devices.
    pub devices: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standing {
    Waiting,
    Refused,
    Member,
    Operator,
}

impl Standing {
    /// Whether they are let in.
    pub fn is_in(self) -> bool {
        matches!(self, Self::Member | Self::Operator)
    }
}

/// The letters and digits of a [`short_code`]: none that is taken for another
/// when read or heard (no I, L, O or U).
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// The bytes of an identity that its code shows: 80 bits, so that nobody makes
/// an identity with the code of another.
const CODE_BYTES: usize = 10;

/// The start of an identity, to be read aloud: how someone who asks to join
/// and an operator know that they speak of the same. Sixteen characters, in
/// groups of four.
pub fn short_code(id: &IdentityKey) -> String {
    let bits = id[..CODE_BYTES]
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1));
    let bits: Vec<u8> = bits.collect();
    let letters = bits.chunks(5).map(|five| {
        let n = five.iter().fold(0, |n, bit| n * 2 + bit);
        char::from(CODE_ALPHABET[usize::from(n)])
    });
    let letters: Vec<char> = letters.collect();
    let groups = letters.chunks(4).map(|g| g.iter().collect::<String>());
    groups.collect::<Vec<_>>().join("-")
}

/// A [`short_code`] as someone typed it, to compare with one: without its
/// dashes and spaces, in capitals, and with the letters that look like a
/// digit read as that digit.
pub fn typed_code(code: &str) -> String {
    let letter = |c: char| match c.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    };
    let kept = code.chars().filter(|c| *c != '-' && !c.is_whitespace());
    kept.map(letter).collect()
}

/// The right to upload [`TOKEN_BYTES`], once. The relay can tell that it
/// granted it, but not to whom (`clos_crypto::token`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Token {
    pub nonce: [u8; 32],
    pub mac: [u8; 32],
}

/// What a browser knows about the relay it is talking to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebBinding {
    /// SHA-256 hashes of the certificates the browser was allowed to accept
    /// (`serverCertificateHashes`).
    CertHashes(Vec<[u8; 32]>),
    /// Host name verified through the Web PKI.
    Host(String),
}

/// Bytes signed by a browser client to authenticate a WebTransport session.
pub fn web_auth_message(nonce: &[u8; 32], binding: &WebBinding) -> Vec<u8> {
    let mut m = Vec::with_capacity(AUTH_WEB_CONTEXT.len() + 32 + 64);
    m.extend_from_slice(AUTH_WEB_CONTEXT);
    m.extend_from_slice(nonce);
    m.extend_from_slice(&postcard::to_allocvec(binding).expect("binding encodes"));
    m
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    BadRequest,
    AuthFailed,
    VersionMismatch,
    RateLimited,
    TooLarge,
    QueueFull,
    RoomFull,
    NotInRoom,
    Internal,
    /// No such blob, or it expired.
    NotFound,
    /// The relay's storage is full, or this identity has had its tokens of
    /// the day.
    QuotaExceeded,
    /// An upload token already spent, expired or never granted.
    BadToken,
    /// The network of the client has had what one may have in a day.
    NetworkLimit,
    /// The relay wakes no device at such an address.
    NoWaking,
    /// Only the operators of a private relay may.
    NotOperator,
}

/// What is wrong with a relay, for the people who use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trouble {
    /// Everything takes longer.
    Slow,
    /// It takes no more messages for those who are away.
    MessagesFull,
    /// It takes no more files.
    FilesFull,
    /// It can store nothing for now.
    NotStoring,
}

/// The operator will stop the relay, or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Maintenance {
    /// Unix times, in ms. It may be over before.
    pub start: u64,
    pub end: u64,
    /// What the operator has to say about it, at most [`MAX_NOTE`]
    /// characters; may be empty.
    pub note: String,
}

/// The longest [`Maintenance::note`], in characters.
pub const MAX_NOTE: usize = 200;

/// How a relay does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// What matters most, if several things go wrong.
    pub trouble: Option<Trouble>,
    pub maintenance: Option<Maintenance>,
}

/// What those who cannot take our voice as it is can take of it
/// ([`ServerMsg::RateCap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightVoice {
    /// On the wire.
    pub bps: u32,
    /// The worst loss on their downlinks.
    pub loss_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        one_time_remaining: u32,
        /// The id of the signed prekey that the relay serves for us: no need
        /// to publish it again.
        signed_prekey: Option<[u8; 32]>,
        /// The [`Pass`] that it takes for ours.
        pass: Option<Pass>,
        /// The largest file that this relay's operator wants, before it is
        /// sealed. The relay only sees blobs: apps check it.
        max_file: u64,
        /// Seconds that a message waits for its recipient. Someone who was
        /// away for longer may have missed some: apps say so.
        keep_messages: u64,
        /// Seconds that a file stays, unless the relay lacks room.
        keep_files: u64,
        /// What the relay calls itself, at most [`MAX_RELAY_NAME`]
        /// characters; empty if its operator gave it no name.
        name: String,
        /// What an address where it wakes us must be made for. `None`: it
        /// wakes nobody.
        wake_key: Option<WakeKey>,
        /// Where it wakes us.
        wake: Option<Box<WakeAddress>>,
        /// What we are at a private relay; `None` at one that is not, and on
        /// an anonymous connection.
        standing: Option<Standing>,
    },
    Bundle {
        req: u32,
        bundle: Option<Box<PrekeyBundle>>,
    },
    /// A payload sent to this identity. The relay does not say who sent it:
    /// only the sealed payload does, to the recipient.
    Deliver {
        id: u64,
        ts: u64,
        /// The one for this identity ([`Recipient::tag`]).
        tag: Tag,
        payload: Bytes,
    },
    /// The relay has it, but for `full`: too many messages wait for these
    /// already.
    Sent {
        req: u32,
        full: Vec<IdentityKey>,
    },
    /// Messages to this identity that found no room since it was last told.
    Refused {
        /// Those that came without its [`Pass`].
        strangers: u32,
        others: u32,
    },
    Error {
        req: u32,
        code: ErrorCode,
    },
    OneTimeLow {
        remaining: u32,
    },
    /// Current members of the room this connection joined (server view, untrusted).
    RoomPeers {
        room: RoomId,
        peers: Vec<MemberId>,
    },
    Pong {
        t: u64,
    },
    /// Another connection authenticated with the same identity.
    Replaced,
    /// Fresh nonce for a browser session to sign.
    Challenge {
        nonce: [u8; 32],
    },
    /// Certificate hashes a browser can pin for its next connections (current and
    /// upcoming short-lived certificates), sent after `Welcome`.
    WebCerts {
        hashes: Vec<[u8; 32]>,
    },
    /// Most the other members of `room` can currently receive from us, in
    /// b/s on the wire (see [`rate`]): the lowest of their
    /// [`ClientMsg::DownlinkBudget`]s, shared among the members talking to
    /// each. [`rate::MAX_WIRE`] lifts the cap. `loss_pct` is the worst
    /// packet loss the relay measures on their downlinks, for the sender
    /// to size its redundancy: it cannot see that loss otherwise.
    /// `video_bps` is the same for our video, which comes after voice: 0
    /// when nobody can take any, [`rate::MAX_VIDEO`] for no cap.
    ///
    /// When some can take much less than the others, or show our video too
    /// small for more ([`ClientMsg::VideoSizes`]), `light` and
    /// `light_video_bps` are for them, and the rest only counts the others:
    /// the sender makes two versions ([`media::Version`]) if its own uplink
    /// has room for both. If it has not, `one_video_bps` is the most for a
    /// video in a single version: what the slowest of all can take, however
    /// small they show it.
    RateCap {
        room: RoomId,
        bps: u32,
        loss_pct: u8,
        light: Option<LightVoice>,
        video_bps: u32,
        light_video_bps: Option<u32>,
        one_video_bps: u32,
    },
    /// Which version of each video we get from now on, when a member makes
    /// two: the light one of those of `light`, the full one of all the others.
    VideoVersion {
        room: RoomId,
        light: Vec<MemberId>,
    },
    BlobCreated {
        req: u32,
        blob: BlobId,
    },
    BlobStored {
        req: u32,
    },
    BlobData {
        req: u32,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// The first of the tokens asked for, as many as this identity may still
    /// have today, and the proof that [`ServerMsg::TokenKey`] made them.
    Tokens {
        req: u32,
        evaluated: Vec<[u8; 32]>,
        #[serde(with = "BigArray")]
        proof: [u8; 64],
    },
    TokenKey {
        req: u32,
        key: [u8; 32],
    },
    RecordStored {
        req: u32,
    },
    /// The data of a [`Record`], if there is one.
    Record {
        req: u32,
        data: Option<Vec<u8>>,
    },
    /// A [`ClientMsg::Signal`] to this identity: nothing to acknowledge.
    Signal {
        payload: Bytes,
    },
    /// To those signed in: after the [`ServerMsg::Welcome`] unless all is
    /// well, then at each change.
    Health(Health),
    /// In place of a [`ServerMsg::Welcome`], which follows once we are let
    /// in: this relay is private. Sent again whenever it changes. Until then
    /// it takes [`ClientMsg::AskToJoin`], [`ClientMsg::Vouched`] and pings.
    Outside {
        /// Of the relay.
        name: String,
        state: Outside,
    },
    /// On an anonymous connection to a private relay: it wants a
    /// [`ClientMsg::Enter`], with a token made with `key`, within
    /// [`ENTRY_GRACE_SECS`]. Instead of the welcome, or later, once someone
    /// was removed.
    Entry {
        key: [u8; 32],
    },
    Members {
        req: u32,
        members: Vec<MemberInfo>,
        /// There are others after these.
        more: bool,
    },
    Decided {
        req: u32,
    },
    /// To the operators of a private relay: so many wait for an answer.
    Asking {
        waiting: u32,
    },
    /// Our voice is not forwarded at present: the room is large
    /// ([`rate::CROWD`]) and [`rate::VOICES`] others talk. Said once in a few
    /// seconds while it lasts.
    Unheard {
        room: RoomId,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0} bytes")]
    TooLarge(usize),
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
    #[error("malformed media packet")]
    BadMedia,
}

pub fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>, ProtoError> {
    Ok(postcard::to_allocvec(v)?)
}

pub fn decode<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<T, ProtoError> {
    Ok(postcard::from_bytes(b)?)
}

/// Lowercase hexadecimal, two digits a byte.
pub fn hex(bytes: &[u8]) -> String {
    let digits = bytes.iter().flat_map(|b| [b >> 4, b & 0xF]);
    digits
        .map(|d| char::from(b"0123456789abcdef"[usize::from(d)]))
        .collect()
}

pub fn now_millis() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Runs an async test, failing it after 10 s instead of letting it hang: a
/// broken read or write path then fails fast, which mutation testing counts
/// as caught rather than as a timeout.
#[cfg(test)]
pub(crate) async fn within<F: std::future::Future>(test: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(10), test)
        .await
        .expect("test hung for 10 s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_has_two_lowercase_digits_a_byte() {
        assert_eq!(hex(&[0x00, 0xab, 0x10, 0xff]), "00ab10ff");
    }

    #[test]
    fn a_short_code_is_the_start_of_an_identity() {
        let mut id = [0; 32];
        id[..11].copy_from_slice(&[
            0x0a, 0xf1, 0x22, 0x3c, 0xff, 0, 0x44, 0x32, 0x14, 0xc7, 0xff,
        ]);
        assert_eq!(short_code(&id), "1BRJ-4F7Z-0123-4567");
        // 80 bits of it, and nothing after
        for (byte, same) in [(9, false), (10, true), (31, true)] {
            let mut other = id;
            other[byte] ^= 1;
            assert_eq!(short_code(&other) == short_code(&id), same, "{byte}");
        }
        assert_eq!(short_code(&[0xff; 32]), "ZZZZ-ZZZZ-ZZZZ-ZZZZ");
    }

    #[test]
    fn a_code_is_read_however_it_is_typed() {
        let plain = "1BRJ4F7Z01234567";
        for typed in [
            "1BRJ-4F7Z-0123-4567",
            " lbrj 4f7z ol23-4567\n",
            "ibrj4f7zO1234567",
        ] {
            assert_eq!(typed_code(typed), plain, "{typed}");
        }
        assert_ne!(typed_code("1BRJ-4F7Z-0123-4568"), plain);
    }

    #[test]
    fn members_and_operators_are_in() {
        use Standing::*;
        let all = [Waiting, Refused, Member, Operator];
        assert_eq!(all.map(Standing::is_in), [false, false, true, true]);
    }

    #[test]
    fn a_page_of_members_fits_a_frame() {
        let all = '\u{10ffff}';
        let m = MemberInfo {
            id: [255; 32],
            name: [all; MAX_ASKER_NAME].iter().collect(),
            note: [all; MAX_ASKER_NOTE].iter().collect(),
            since: u64::MAX,
            standing: Standing::Operator,
            devices: u32::MAX,
        };
        let page = ServerMsg::Members {
            req: u32::MAX,
            members: vec![m; MEMBERS_PAGE],
            more: true,
        };
        assert!(encode(&page).unwrap().len() < MAX_FRAME);
    }

    /// The limits are part of the protocol: both ends must agree on them.
    #[test]
    fn protocol_limits() {
        assert_eq!(MAX_FRAME, 262_144);
        assert_eq!(MAX_PAYLOAD, 131_072);
        assert_eq!(MAX_SIGNAL, 1024);
        assert_eq!(MAX_RECIPIENTS, 256);
        assert_eq!(MAX_ROOM_SIZE, 32);
        assert_eq!(BLOB_CHUNK, 65_536);
        assert_eq!(MAX_BLOB, 104_923_136);
        assert!(payload_fits(0));
        assert!(payload_fits(MAX_PAYLOAD));
        assert!(!payload_fits(MAX_PAYLOAD + 1));
        assert_eq!((MESSAGE_COST, SEND_COST), (256, 4_194_304));
        assert_eq!(recipients_at_once(0), MAX_RECIPIENTS);
        assert_eq!(recipients_at_once(SEND_COST / MAX_RECIPIENTS), 252);
        assert_eq!(recipients_at_once(MAX_PAYLOAD), 31);
        assert_eq!(recipients_at_once(SEND_COST), 1);
    }

    #[test]
    fn blob_payment() {
        assert_eq!(TOKEN_BYTES, 1 << 20, "a token pays for 1 MiB");
        assert_eq!(blob_tokens(0), 0);
        assert_eq!(blob_tokens(1), 1);
        assert_eq!(blob_tokens(TOKEN_BYTES), 1);
        assert_eq!(blob_tokens(2 * TOKEN_BYTES + 1), 3);
        assert!(blob_tokens(MAX_BLOB) <= TOKEN_BATCH);
    }

    #[test]
    fn blob_chunking() {
        let c = BLOB_CHUNK as u64;
        assert_eq!(blob_chunks(0), 0);
        assert_eq!(blob_chunks(1), 1);
        assert_eq!(blob_chunks(c), 1);
        assert_eq!(blob_chunks(c + 1), 2);
        assert_eq!(blob_chunk_len(c + 1, 0), BLOB_CHUNK);
        assert_eq!(blob_chunk_len(c + 1, 1), 1);
        assert_eq!(blob_chunk_len(c + 1, 2), 0);
        assert_eq!(blob_chunk_len(5, 0), 5);
    }

    #[test]
    fn clock_is_unix_milliseconds() {
        // after 2025-01-01, before 2100-01-01
        let now = now_millis();
        assert!(
            (1_735_689_600_000..4_102_444_800_000).contains(&now),
            "{now}"
        );
    }
}
