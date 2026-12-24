//! The client core: a single-threaded actor owning all state. Every input
//! (UI command, server message, timer) is processed sequentially, which makes
//! ratchet updates trivially race-free. Nothing here ever blocks the UI.

use crate::api::*;
use crate::audio::AudioEngine;
use crate::calls;
use crate::content::*;
use crate::group::{Group, GroupEdit, Person};
use crate::media::MediaShared;
use crate::net::{Net, NetEvent};
use crate::picture::is_picture;
use crate::rt::{self, Instant};
use crate::store::*;
use crate::transfer::{self, MemoryCache};
use crate::video::{self, Pictures, What};
use crate::wallet::Wallet;
use hearth_crypto::Identity;
use hearth_crypto::devices::{Devices, open_record, record_slot};
use hearth_crypto::link::LinkCode;
use hearth_crypto::media::{MediaSender, OwnKey};
use hearth_crypto::prims::{random, sha256};
use hearth_crypto::seal::{GroupSeal, Opened, open_direct, seal_direct};
use hearth_crypto::sender_key::{GroupId, GroupMessage, OwnSenderKey, SenderKeyDistribution};
use hearth_crypto::session::DirectMessage;
use hearth_crypto::{CryptoError, identity_to_string};
use hearth_proto::media::MAX_PROOFS;
use hearth_proto::*;
use hearth_video::Source;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;

#[cfg(any(test, fuzzing))]
pub mod bench;

mod alerts;
mod backup;
mod calllog;
mod devices;
mod groups;
mod lifetime;
mod linking;
mod messages;
mod sync;
use alerts::{Ring, Told};
use linking::{Joining, Linking};

const MAX_BODY: usize = 8000;
const RING_TIMEOUT: Duration = Duration::from_secs(45);
/// How long the microphone is still heard once the key of push-to-talk is
/// released.
const TALK_TAIL: Duration = Duration::from_millis(200);
const EPHEMERAL_TTL_MS: u64 = 60_000;
const PENDING_GROUP_MAX: usize = 1000;
/// Sealed group messages kept for a member whose devices we do not know.
const PENDING_ENVELOPES_MAX: usize = 1000;
const MIN_ONE_TIME: u32 = 40;
const ONE_TIME_BATCH: usize = 100;
/// Shorter recordings are a slip of the finger: dropped.
const MIN_VOICE_MS: u32 = 500;

pub enum Internal {
    /// The prekeys of a device.
    Bundle(IdentityKey, Option<Box<PrekeyBundle>>),
    /// Something arrived at the address of our link code.
    Asked { id: u64, payload: bytes::Bytes },
    /// The copy for a new device is on the relay, or not.
    CopyGiven {
        key: IdentityKey,
        code: LinkCode,
        result: Result<FileRef, String>,
    },
    /// The copy of our main device's profile, on a new one.
    CopyTaken(Result<Vec<u8>, String>),
    /// The record of a person.
    Devices(IdentityKey, Option<Vec<u8>>),
    /// An asynchronous state write finished (browser storage).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Saved(Result<(), String>),
    /// Audio failed after the call started (browser: permission, devices,
    /// codec load), or only partly works (no microphone).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    AudioError(String),
    /// A sound device of the call was unplugged, or the chosen one is back:
    /// reopen them (desktop).
    #[cfg_attr(not(native_audio), allow(dead_code))]
    AudioDevicesChanged,
    /// Someone shows something else, or no longer.
    VideosChanged,
    /// One of our videos stopped by itself, or could not start; without an
    /// error, the user changed their mind.
    VideoEnded {
        source: Source,
        run: u32,
        error: Option<String>,
    },
    /// A voice message recorded, or why it could not be.
    #[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
    Recorded(Result<Option<(Vec<u8>, u32)>, String>),
    /// An upload ended.
    Uploaded {
        id: MsgId,
        result: Result<BlobId, String>,
    },
    /// A file was read from the cache or downloaded.
    Fetched {
        conv: ConvId,
        id: MsgId,
        blob: BlobId,
        result: Result<Vec<u8>, String>,
        from_disk: bool,
    },
}

/// A file being uploaded; announced once the relay holds all of it.
struct Upload {
    conv: ConvId,
    channel: Option<String>,
    /// Without its file.
    message: Message,
    key: [u8; 32],
    data: Arc<Vec<u8>>,
    view: AttachmentView,
    _task: rt::Task,
}

struct Call {
    id: CallId,
    room: RoomId,
    /// Ours in the room, across connections.
    seat: [u8; 16],
    conv: ConvId,
    phase: CallPhase,
    allowed: BTreeSet<IdentityKey>,
    in_room: BTreeSet<IdentityKey>,
    keyed: BTreeSet<IdentityKey>,
    epoch: u32,
    muted: bool,
    deafened: bool,
    audio: Option<AudioEngine>,
    audio_error: Option<String>,
    /// We called.
    ours: bool,
    started: Instant,
    /// Since the other one came.
    talking: Option<Instant>,
}

pub struct Engine {
    pub st: State,
    pub storage: Storage,
    pub id: Arc<Identity>,
    /// The signed-in session: receives, publishes prekeys.
    pub net: Arc<Net>,
    /// The anonymous session: sends, fetches bundles, transfers files, calls.
    pub anon: Arc<Net>,
    pub media: Arc<MediaShared>,
    pub events: async_channel::Sender<Event>,
    pub internal_tx: mpsc::UnboundedSender<Internal>,
    pub audio_enabled: bool,
    video: video::platform::Devices,
    dirty: bool,
    /// An asynchronous save is in flight; `acks_after_save` waits for it.
    saving: bool,
    acks_after_save: Vec<u64>,
    to_ack: Vec<u64>,
    inflight: HashSet<IdentityKey>,
    call: Option<Call>,
    ringing: HashMap<CallId, (IdentityKey, Instant)>,
    voice: HashMap<GroupId, BTreeSet<IdentityKey>>,
    connected: bool,
    anon_connected: bool,
    /// The live session goes over TCP (UDP blocked).
    over_tcp: bool,
    uploads: HashMap<MsgId, Upload>,
    wallet: Wallet,
    /// The wallet was filled for this anonymous session.
    stocked: bool,
    downloads: HashMap<MsgId, rt::Task>,
    files: MemoryCache,
    files_dir: Option<std::path::PathBuf>,
    notes: Notes,
    /// Alerts given lately, by conversation; those of strangers share one.
    told: HashMap<Option<ConvId>, Told>,
    /// A code of ours that adds a device.
    linking: Option<Linking>,
    /// A code typed here, to be a device of someone.
    joining: Option<Joining>,
    /// This profile is now that of a device of someone: start again.
    joined: bool,
    /// Our devices may have changed without a word: ask the relay.
    check_devices: bool,
    /// We do what another of our devices did: nobody is told.
    mirroring: bool,
    talk: Talk,
}

/// The key of push-to-talk.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Talk {
    #[default]
    Up,
    Down,
    /// Released a moment ago: the end of the last word is still heard.
    Released(Instant),
}

/// Voice messages being recorded or played.
#[derive(Default)]
struct Notes {
    /// Sound devices opened for them outside a call (a call's are used
    /// during one).
    audio: Option<AudioEngine>,
    /// `audio` has the microphone open.
    mic: bool,
    recording: Option<(ConvId, Option<String>)>,
    /// A recording being finished, for this conversation.
    finishing: Option<(ConvId, Option<String>)>,
    playing: Option<(ConvId, MsgId)>,
    /// Waiting for this message's file to start playing.
    fetching: Option<(ConvId, MsgId)>,
    ring: Ring,
}

impl Notes {
    /// No voice message is being recorded or played.
    fn idle(&self) -> bool {
        self.recording.is_none()
            && self.finishing.is_none()
            && self.playing.is_none()
            && self.fetching.is_none()
    }
}

fn clean(s: &str, max: usize, multiline: bool) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (multiline && (*c == '\n' || *c == '\t')))
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

fn short(id: &IdentityKey) -> String {
    identity_to_string(id).chars().take(8).collect()
}

/// A group's calls: one at a time, which changes with the group's secret.
fn group_call(g: &GroupState) -> CallId {
    sha256(&[b"hearth-group-call-v1", &g.secret, &g.id])
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        st: State,
        storage: Storage,
        id: Arc<Identity>,
        net: Arc<Net>,
        anon: Arc<Net>,
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        internal_tx: mpsc::UnboundedSender<Internal>,
        audio_enabled: bool,
        pictures: Arc<Pictures>,
    ) -> Self {
        let changes = internal_tx.clone();
        media.video.wire(
            Arc::new(video::platform::Decoders(pictures.clone())),
            Box::new(move || {
                let _ = changes.send(Internal::VideosChanged);
            }),
        );
        let video = video::platform::Devices::new(
            media.clone(),
            pictures,
            internal_tx.clone(),
            audio_enabled,
        );
        let wallet = Wallet::new(net.clone(), anon.clone(), st.tokens.clone());
        media.voice.store(st.voice.to_bits(), Ordering::Relaxed);
        let files_dir = storage.files_dir();
        let mut st = st;
        // uploads do not survive a restart: the file is no longer in memory
        for h in st.history.values_mut() {
            let lost = |m: &MessageView| {
                m.outgoing
                    && m.status == MessageStatus::Pending
                    && m.attachment.is_some()
                    && !st.files.contains_key(&m.id)
            };
            // looked for first: what is borrowed to be changed is saved again
            let lost: Vec<usize> = (0..h.len()).filter(|&i| lost(&h[i])).collect();
            for i in lost {
                h[i].status = MessageStatus::Failed;
            }
        }
        Self {
            st,
            storage,
            id,
            net,
            anon,
            media,
            events,
            internal_tx,
            audio_enabled,
            video,
            dirty: false,
            saving: false,
            acks_after_save: Vec::new(),
            to_ack: Vec::new(),
            inflight: HashSet::new(),
            call: None,
            ringing: HashMap::new(),
            voice: HashMap::new(),
            connected: false,
            anon_connected: false,
            over_tcp: false,
            uploads: HashMap::new(),
            wallet,
            stocked: false,
            downloads: HashMap::new(),
            files: MemoryCache::default(),
            files_dir,
            notes: Notes::default(),
            told: HashMap::new(),
            linking: None,
            joining: None,
            joined: false,
            check_devices: false,
            mirroring: false,
            talk: Talk::default(),
        }
    }

    fn me(&self) -> IdentityKey {
        self.st.me
    }

    fn emit(&self, e: Event) {
        let _ = self.events.try_send(e);
    }

    fn error(&self, s: impl Into<String>) {
        self.emit(Event::Error(s.into()));
    }

    /// Connect to the profile's relay, which just changed.
    fn relay_changed(&mut self) {
        if let Some(r) = &self.st.relay {
            self.net.set_target(r, Some(self.id.clone()));
            // it follows once the signed-in session is there
            self.anon.clear_target();
            self.emit(Event::Relay(r.clone()));
            self.dirty = true;
        }
    }

    pub async fn run(
        mut self,
        mut cmds: mpsc::UnboundedReceiver<Command>,
        mut net_rx: mpsc::UnboundedReceiver<NetEvent>,
        mut anon_rx: mpsc::UnboundedReceiver<NetEvent>,
        mut internal_rx: mpsc::UnboundedReceiver<Internal>,
    ) {
        self.emit(Event::Ready(Box::new(self.snapshot())));
        rt::spawn(transfer::disk::prune(
            self.files_dir.clone(),
            self.st.files.values().map(|f| f.blob).collect(),
        ));
        let mut flush = rt::Interval::new(Duration::from_millis(150));
        let mut maint = rt::Interval::new(Duration::from_secs(15));
        self.tell_restored();
        let restored = loop {
            tokio::select! {
                biased;
                c = cmds.recv() => match c {
                    Some(Command::Shutdown) | None => break false,
                    Some(Command::Restore { backup, passphrase }) => {
                        if self.restore(&backup, &passphrase.0) {
                            break true;
                        }
                    }
                    Some(c) => self.command(c),
                },
                Some(e) = net_rx.recv() => self.net_event(e),
                Some(e) = anon_rx.recv() => self.anon_event(e),
                Some(i) = internal_rx.recv() => {
                    self.internal(i);
                    if self.joined {
                        break true;
                    }
                }
                _ = flush.tick() => {
                    self.notes_progress();
                    self.ring();
                    self.alert_more();
                    self.talk_ends();
                    self.flush();
                }
                _ = maint.tick() => self.maintenance(now_millis()),
            }
        };
        self.leave_call();
        self.stop_linking();
        self.dirty = true;
        // final save, waiting for an asynchronous one if needed
        for _ in 0..3 {
            self.flush();
            if !self.saving {
                break;
            }
            match rt::timeout(Duration::from_secs(3), internal_rx.recv()).await {
                Ok(Some(i)) => self.internal(i),
                _ => break,
            }
        }
        tokio::join!(self.net.shutdown(), self.anon.shutdown());
        let events = self.events.clone();
        drop(self); // and its lock on the profile
        if restored {
            let _ = events.try_send(Event::Restored);
        }
    }

    // ---------------------------------------------------------------- views

    fn contact_view(&self, id: &IdentityKey) -> Option<ContactView> {
        let c = self.st.contacts.get(id)?;
        Some(ContactView {
            id: *id,
            name: c.name.clone(),
            announced_name: c.announced.clone(),
            picture: c.picture.clone().filter(|_| c.accepted),
            accepted: c.accepted,
            unread: c.unread,
            muted: c.muted,
            pinned: c.pinned,
            lifetime: c.lifetime,
        })
    }

    fn group_view(&self, g: &GroupId) -> Option<GroupView> {
        let gr = self.st.groups.get(g)?;
        Some(GroupView {
            id: *g,
            name: gr.state.name.clone(),
            picture: gr.state.picture.clone(),
            admins: gr.state.active().copied().collect(),
            by: gr.by,
            link: gr.state.link,
            people: gr.people.iter().map(|(p, who)| (*p, who.clone())).collect(),
            accepted: gr.accepted,
            members: gr.state.members.clone(),
            channels: gr.state.channels.clone(),
            unread: gr.unread,
            muted: gr.muted,
            pinned: gr.pinned,
            lifetime: gr.state.lifetime,
            voice: self
                .voice
                .get(g)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
        })
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            me: self.me(),
            own_devices: self.own_devices(),
            removed: self.st.removed,
            display_name: self.st.display_name.clone(),
            picture: self.st.picture.clone(),
            relay: self.st.relay.clone(),
            voice: self.st.voice,
            push_to_talk: self.st.push_to_talk.clone(),
            updates: self.st.updates,
            devices: self.st.devices.clone(),
            alerts: self.st.alerts,
            volumes: self.st.volumes.iter().map(|(id, v)| (*id, *v)).collect(),
            passphrase: self.storage.sealer.has_passphrase(),
            contacts: self
                .st
                .contacts
                .keys()
                .filter_map(|k| self.contact_view(k))
                .collect(),
            groups: self
                .st
                .groups
                .keys()
                .filter_map(|g| self.group_view(g))
                .collect(),
            blocked: self.blocked(),
            history: self
                .st
                .history
                .iter()
                .map(|(c, h)| {
                    let older = h.len().saturating_sub(SNAPSHOT_HISTORY);
                    (*c, h.range(older..).cloned().collect())
                })
                .collect(),
        }
    }

    fn emit_contact(&self, id: &IdentityKey) {
        if let Some(v) = self.contact_view(id) {
            self.emit(Event::Contact(v));
        }
    }

    fn emit_group(&self, g: &GroupId) {
        if let Some(v) = self.group_view(g) {
            self.emit(Event::Group(v));
        }
    }

    fn emit_call(&self) {
        let v = self.call.as_ref().map(|c| CallView {
            id: c.id,
            conv: c.conv,
            phase: c.phase.clone(),
            participants: c.keyed.iter().copied().collect(),
            muted: c.muted,
            deafened: c.deafened,
            audio_error: c.audio_error.clone(),
            camera: self.video.on(Source::Camera),
            screen: self.video.on(Source::Screen),
            videos: (self.media.video.theirs().into_iter())
                .filter(|(who, ..)| c.keyed.contains(who))
                .map(|(who, source, stalled)| VideoView {
                    who,
                    source,
                    stalled,
                })
                .collect(),
        });
        self.emit(Event::Call(v));
    }

    // ---------------------------------------------------------- persistence

    fn flush(&mut self) {
        if self.saving {
            return;
        }
        if self.dirty {
            match self.storage.persist(&mut self.st, &self.internal_tx) {
                Persist::Done(Ok(())) => self.dirty = false,
                Persist::Done(Err(e)) => {
                    self.error(format!("Could not save: {e:#}"));
                    return; // do not ack what we could not persist
                }
                Persist::Pending => {
                    self.dirty = false;
                    self.saving = true;
                    self.acks_after_save = std::mem::take(&mut self.to_ack);
                    return;
                }
            }
        }
        // Ack only after the state that consumed the messages is on disk:
        // a crash can never lose a message nor desynchronise a ratchet.
        if !self.to_ack.is_empty()
            && self.net.send(ClientMsg::Ack {
                ids: self.to_ack.clone(),
            })
        {
            self.to_ack.clear();
        }
    }

    fn maintenance(&mut self, now: u64) {
        // drop stale real-time signalling
        let before = self.st.outbox.len();
        self.st
            .outbox
            .retain(|o| !o.ephemeral || now.saturating_sub(o.created) < EPHEMERAL_TTL_MS);
        for q in self.st.pending_plain.values_mut() {
            q.retain(|p| {
                !is_ephemeral(&p.content) || now.saturating_sub(p.created) < EPHEMERAL_TTL_MS
            });
        }
        self.st.pending_plain.retain(|_, q| !q.is_empty());
        if before != self.st.outbox.len() {
            self.dirty = true;
        }
        self.expire(now);
        self.expire_linking();
        // ringing timeouts
        let expired: Vec<CallId> = self
            .ringing
            .iter()
            .filter(|(_, (_, t))| t.elapsed() > RING_TIMEOUT)
            .map(|(r, _)| *r)
            .collect();
        for call in expired {
            self.stop_ringing(call, CallEnd::Missed);
        }
        if let Some(c) = &self.call
            && c.phase == CallPhase::Outgoing
            && c.started.elapsed() > RING_TIMEOUT
        {
            self.emit(Event::Notice("No answer.".into()));
            self.leave_call();
        }
        if self.connected && self.st.prekeys.needs_rotation(now) {
            self.st.prekeys.rotate_signed(now);
            self.publish_bundle();
        }
        self.send_waiting();
        if self.connected && self.anon_connected && self.wallet.used() && !self.stocked {
            self.stocked = true;
            let wallet = self.wallet.clone();
            rt::spawn(async move { wallet.stock_up().await });
        }
    }

    // -------------------------------------------------------------- network

    fn net_event(&mut self, e: NetEvent) {
        match e {
            NetEvent::Connecting { attempt } => {
                self.emit(Event::Connection(ConnState::Connecting { attempt }))
            }
            NetEvent::Offline {
                retry_in_ms,
                reason,
            } => {
                self.connected = false;
                self.emit(Event::Connection(ConnState::Offline {
                    retry_in_ms,
                    reason,
                }));
            }
            NetEvent::Rtt(rtt_ms) => self.emit(Event::Connection(ConnState::Connected {
                rtt_ms,
                tcp: self.over_tcp,
            })),
            NetEvent::Pins => {
                // not those of a relay left since
                let pins = self.net.pins();
                if let Some(r) = self.st.relay.as_mut().filter(|r| r.pins != pins) {
                    r.pins = pins;
                    let r = r.clone();
                    self.dirty = true;
                    if self.connected {
                        // the anonymous session checks the same certificates
                        self.anon.set_target(&r, None);
                    }
                    self.emit(Event::Relay(r));
                }
            }
            NetEvent::Connected {
                one_time_remaining,
                has_bundle,
                tcp,
            } => {
                self.connected = true;
                self.over_tcp = tcp;
                // Only now: two handshakes at once overflow a slow link, and
                // the relay's certificate may just have been learnt.
                if let Some(r) = &self.st.relay
                    && !self.anon.targets(&r.addr, &r.pins)
                {
                    self.anon.set_target(r, None);
                }
                if !has_bundle {
                    // fresh server (or it lost its state): our old one-time keys are gone
                    self.st.prekeys.clear_one_time();
                }
                self.publish_bundle();
                if one_time_remaining < MIN_ONE_TIME || !has_bundle {
                    self.upload_one_time();
                }
            }
            NetEvent::Msg(m) => self.server_msg(*m),
        }
    }

    /// The anonymous session's events. The signed-in one tells the user how
    /// the connection is doing and learns the relay's certificate.
    fn anon_event(&mut self, e: NetEvent) {
        match e {
            NetEvent::Connected { .. } => {
                self.anon_connected = true;
                self.stocked = false;
                self.publish_devices();
                self.join_room();
                self.send_waiting();
            }
            NetEvent::Offline { .. } => {
                self.anon_connected = false;
                self.inflight.clear();
                self.st.outbox.iter_mut().for_each(|o| o.sent = false);
            }
            NetEvent::Msg(m) => self.server_msg(*m),
            NetEvent::Connecting { .. } | NetEvent::Rtt(_) | NetEvent::Pins => {}
        }
    }

    fn publish_bundle(&mut self) {
        let spk = self.st.prekeys.signed_prekey(&self.id);
        self.net.send(ClientMsg::PublishBundle {
            identity_x: self.id.x.public,
            identity_x_sig: self.id.x_sig,
            signed_prekey: Box::new(spk),
        });
        self.dirty = true;
    }

    fn upload_one_time(&mut self) {
        let keys = self.st.prekeys.generate_one_time(ONE_TIME_BATCH);
        // persist the secrets before the public halves can be handed out
        self.dirty = true;
        self.flush();
        self.net.send(ClientMsg::UploadOneTime { keys });
    }

    /// Send what this connection has not carried yet, and ask again for the
    /// prekey bundles that messages wait for. A message goes once per
    /// connection: on a slow link, a copy only delays what comes after.
    fn send_waiting(&mut self) {
        if !self.anon_connected {
            return;
        }
        let waiting: Vec<IdentityKey> = self.st.pending_plain.keys().copied().collect();
        let people = self.st.pending_envelopes.keys().copied();
        let waiting: HashSet<_> = waiting.into_iter().chain(people).collect();
        for p in waiting {
            self.request_keys(p);
        }
        for o in self.st.outbox.iter_mut().filter(|o| !o.sent) {
            o.sent = self.anon.send(ClientMsg::Send {
                req: o.req,
                to: o.to.clone(),
                payload: o.payload.clone(),
            });
        }
    }

    fn server_msg(&mut self, m: ServerMsg) {
        match m {
            ServerMsg::Deliver { id, ts, payload } => {
                self.to_ack.push(id);
                self.dirty = true;
                self.deliver(ts, payload.into());
            }
            ServerMsg::Sent { req } => {
                if let Some(pos) = self.st.outbox.iter().position(|o| o.req == req) {
                    let o = self.st.outbox.remove(pos).unwrap();
                    self.dirty = true;
                    if let Some((conv, id)) = o.msg {
                        self.set_status(conv, id, MessageStatus::Sent);
                    }
                }
            }
            ServerMsg::Error { req, code } => {
                if let Some(pos) = self.st.outbox.iter().position(|o| o.req == req) {
                    match code {
                        // tried again by maintenance
                        ErrorCode::RateLimited => self.st.outbox[pos].sent = false,
                        _ => {
                            self.st.outbox.remove(pos);
                            self.dirty = true;
                            self.error(format!("Message refused by the server ({code:?})"));
                        }
                    }
                } else if code == ErrorCode::RoomFull {
                    self.error("The voice channel is full.");
                    self.leave_call();
                }
            }
            ServerMsg::OneTimeLow { .. } => self.upload_one_time(),
            ServerMsg::RoomPeers { room, peers } => self.room_peers(room, peers),
            ServerMsg::RateCap {
                video_bps,
                room,
                bps,
                loss_pct,
            } => {
                if self.call.as_ref().is_some_and(|c| c.room == room) {
                    self.media.set_rate_cap(bps, loss_pct.into());
                    self.media.video.set_cap(video_bps);
                }
            }
            ServerMsg::Welcome { .. }
            | ServerMsg::Bundle { .. }
            | ServerMsg::Pong { .. }
            | ServerMsg::Replaced
            | ServerMsg::Challenge { .. }
            | ServerMsg::WebCerts { .. }
            | ServerMsg::BlobCreated { .. }
            | ServerMsg::BlobStored { .. }
            | ServerMsg::BlobData { .. }
            | ServerMsg::Tokens { .. }
            | ServerMsg::TokenKey { .. }
            | ServerMsg::RecordStored { .. }
            | ServerMsg::Record { .. } => {}
        }
    }

    fn set_status(&mut self, conv: ConvId, id: MsgId, status: MessageStatus) {
        if let Some(h) = self.st.history.get_mut(&conv)
            && let Some(m) = h.iter_mut().rev().find(|m| m.id == id)
        {
            m.status = status;
        }
        self.emit(Event::MessageStatus { conv, id, status });
    }

    fn internal(&mut self, i: Internal) {
        match i {
            Internal::AudioDevicesChanged => {
                if self.call.as_ref().is_some_and(|c| c.audio.is_some()) {
                    self.restart_audio();
                }
            }
            Internal::VideosChanged => {
                if self.call.is_some() {
                    self.emit_call();
                }
            }
            Internal::VideoEnded { source, run, error } => {
                if self.video.ended(source, run) {
                    if let Some(e) = error {
                        let what = match source {
                            Source::Camera => "Camera",
                            Source::Screen => "Screen sharing",
                        };
                        self.error(format!("{what}: {e}"));
                    }
                    self.emit_call();
                }
            }
            Internal::AudioError(e) => {
                if let Some(c) = self.call.as_mut() {
                    c.audio_error = Some(e);
                    self.emit_call();
                }
            }
            Internal::Saved(r) => {
                self.saving = false;
                self.storage.save_ended(r.is_ok());
                let mut acks = std::mem::take(&mut self.acks_after_save);
                if let Err(e) = r {
                    self.error(format!("Could not save: {e}"));
                    self.dirty = true;
                }
                acks.append(&mut self.to_ack);
                self.to_ack = acks;
            }
            Internal::Recorded(r) => self.recorded(r),
            Internal::Uploaded { id, result } => self.uploaded(id, result),
            Internal::Fetched {
                conv,
                id,
                blob,
                result,
                from_disk,
            } => {
                self.downloads.remove(&id);
                match result {
                    Ok(data) => {
                        let data = Arc::new(data);
                        if !from_disk && let Some(f) = self.st.files.get(&id) {
                            transfer::disk::write(self.files_dir.clone(), f.clone(), data.clone());
                        }
                        self.files.put(blob, data.clone());
                        if self.notes.fetching == Some((conv, id)) {
                            self.notes.fetching = None;
                            self.start_playing(conv, id, data.to_vec());
                        }
                        self.emit(Event::File {
                            conv,
                            id,
                            data: data.to_vec(),
                        });
                    }
                    Err(reason) => self.fetch_failed(conv, id, reason),
                }
            }
            Internal::Asked { id, payload } => self.asked(id, &payload),
            Internal::CopyGiven { key, code, result } => self.copy_given(key, &code, result),
            Internal::CopyTaken(copy) => self.copy_taken(copy),
            Internal::Devices(person, data) => self.devices_answer(person, data),
            Internal::Bundle(peer, bundle) => {
                self.inflight.remove(&peer);
                match bundle {
                    Some(b) if b.identity == peer => match self.st.sessions.start(&self.id, &b) {
                        Ok(()) => {
                            self.dirty = true;
                            let q = self.st.pending_plain.remove(&peer).unwrap_or_default();
                            for p in q {
                                self.send_to_device(peer, p.content, p.msg);
                            }
                        }
                        Err(e) => self.error(format!("Invalid keys for {}: {e}", short(&peer))),
                    },
                    _ => {}
                }
            }
        }
    }

    // ----------------------------------------------------------------- files

    fn send_file(
        &mut self,
        (conv, channel): (ConvId, Option<String>),
        name: String,
        data: Vec<u8>,
        caption: String,
        reply: Option<MsgId>,
        duration_ms: Option<u32>,
    ) {
        if data.len() as u64 > MAX_FILE {
            self.error(format!("Files are limited to {} MB.", MAX_FILE >> 20));
            return;
        }
        let Some(channel) = self.channel_for(&conv, channel) else {
            return;
        };
        let name = transfer::clean_name(&name);
        let (mime, dims) = transfer::sniff(&name, &data);
        let view = AttachmentView {
            name,
            mime,
            size: data.len() as u64,
            dims,
            duration_ms,
        };
        let (id, key): (MsgId, [u8; 32]) = (random(), random());
        let message = Message {
            reply,
            lifetime: self.lifetime(&conv),
            ..Message::text(id, now_millis(), clean(&caption, MAX_BODY, true))
        };
        self.show_outgoing(conv, channel.clone(), &message, Some(view.clone()));
        let data = Arc::new(data);
        let task = transfer::spawn_upload(
            self.wallet.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            conv,
            id,
            key,
            data.clone(),
        );
        self.uploads.insert(
            id,
            Upload {
                conv,
                channel,
                message,
                key,
                data,
                view,
                _task: task,
            },
        );
    }

    fn uploaded(&mut self, id: MsgId, result: Result<BlobId, String>) {
        let Some(u) = self.uploads.remove(&id) else {
            return;
        };
        let still_there = self
            .st
            .history
            .get(&u.conv)
            .is_some_and(|h| h.iter().rev().any(|m| m.id == id));
        if !still_there {
            return; // the conversation was removed meanwhile
        }
        let blob = match result {
            Ok(b) => b,
            Err(reason) => {
                self.dirty = true;
                self.set_status(u.conv, id, MessageStatus::Failed);
                self.emit(Event::FileFailed {
                    conv: u.conv,
                    id,
                    reason,
                });
                return;
            }
        };
        let file = FileRef {
            blob,
            key: u.key,
            size: u.view.size,
            name: u.view.name,
            mime: u.view.mime,
            dims: u.view.dims,
            duration_ms: u.view.duration_ms,
        };
        self.st.files.insert(id, file.clone());
        self.dirty = true;
        self.files.put(blob, u.data.clone());
        transfer::disk::write(self.files_dir.clone(), file.clone(), u.data);
        let message = Message {
            file: Some(file),
            ..u.message
        };
        self.send_message(u.conv, u.channel, message);
    }

    fn fetch_file(&mut self, conv: ConvId, id: MsgId) {
        if let Some(u) = self.uploads.get(&id) {
            let data = u.data.to_vec();
            self.emit(Event::File { conv, id, data });
            return;
        }
        let Some(file) = self.st.files.get(&id).cloned() else {
            self.fetch_failed(conv, id, "This file is not available.".into());
            return;
        };
        if let Some(data) = self.files.get(&file.blob) {
            let data = data.to_vec();
            self.emit(Event::File { conv, id, data });
            return;
        }
        if self.downloads.contains_key(&id) {
            return;
        }
        let task = transfer::spawn_download(
            self.anon.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            self.files_dir.clone(),
            conv,
            id,
            file,
        );
        self.downloads.insert(id, task);
    }

    // -------------------------------------------------------- voice messages

    /// The sound devices for voice messages: the call's during one, else
    /// opened on demand.
    fn note_audio(&mut self, mic: bool) -> Result<&AudioEngine, String> {
        if !AudioEngine::VOICE_MESSAGES {
            return Err(crate::audio::NO_VOICE_MESSAGES.into());
        }
        if let Some(c) = &self.call {
            return c
                .audio
                .as_ref()
                .ok_or_else(|| "Sound is not working.".into());
        }
        if mic && !self.notes.mic {
            self.notes.audio = None; // opened to play: reopened with the microphone
        }
        if self.notes.audio.is_none() {
            let (audio, error) = self.start_audio(mic);
            self.notes.mic = mic;
            self.notes.audio = Some(audio.ok_or_else(|| {
                format!(
                    "Could not open the sound devices: {}",
                    error.unwrap_or_default()
                )
            })?);
        }
        Ok(self.notes.audio.as_ref().unwrap())
    }

    /// Close the devices opened for voice messages once nothing uses them.
    fn release_note_audio(&mut self) {
        if self.notes.idle() && self.notes.ring != Ring::On {
            self.notes.audio = None;
        }
    }

    fn record_voice(&mut self, conv: ConvId, channel: Option<String>) {
        if self.call.is_some() {
            self.error("End the call to record a voice message.");
            return;
        }
        if self.notes.recording.is_some() {
            self.stop_recording(false);
        }
        self.stop_voice();
        let started = self
            .note_audio(true)
            .and_then(|a| a.start_recording().map_err(|e| format!("{e:#}")));
        match started {
            Ok(()) => {
                self.notes.recording = Some((conv, channel));
                self.emit(Event::Recording(Some(RecordingView { conv, ms: 0 })));
            }
            Err(e) => {
                self.error(e);
                self.release_note_audio();
            }
        }
    }

    /// Stop recording; a message kept comes back as `Internal::Recorded`.
    fn stop_recording(&mut self, send: bool) {
        let Some(to) = self.notes.recording.take() else {
            return;
        };
        if let Some(a) = &self.notes.audio {
            a.stop_recording(send);
            if send {
                self.notes.finishing = Some(to);
            }
        }
        self.emit(Event::Recording(None));
        self.release_note_audio();
    }

    fn recorded(&mut self, r: Result<Option<(Vec<u8>, u32)>, String>) {
        let Some((conv, channel)) = self.notes.finishing.take() else {
            return;
        };
        match r {
            Ok(Some((data, ms))) if ms >= MIN_VOICE_MS => self.send_voice(conv, channel, data, ms),
            Err(e) => self.error(format!("Could not record: {e}")),
            _ => {}
        }
        self.release_note_audio();
    }

    fn send_voice(&mut self, conv: ConvId, channel: Option<String>, data: Vec<u8>, ms: u32) {
        let ms = ms.min(transfer::MAX_VOICE_MS);
        let name = "Voice message.ogg".to_string();
        self.send_file((conv, channel), name, data, String::new(), None, Some(ms));
    }

    fn play_voice(&mut self, conv: ConvId, id: MsgId) {
        self.stop_voice();
        let cached = match self.uploads.get(&id) {
            Some(u) => Some(u.data.to_vec()),
            None => self
                .st
                .files
                .get(&id)
                .and_then(|f| self.files.get(&f.blob))
                .map(|d| d.to_vec()),
        };
        match cached {
            Some(data) => self.start_playing(conv, id, data),
            None => {
                self.notes.fetching = Some((conv, id));
                self.emit(Event::Playing(Some(PlayingView {
                    conv,
                    id,
                    ms: 0,
                    total_ms: 0,
                })));
                self.fetch_file(conv, id);
            }
        }
    }

    fn start_playing(&mut self, conv: ConvId, id: MsgId, data: Vec<u8>) {
        match self.note_audio(false) {
            Ok(a) => {
                a.play(data);
                self.notes.playing = Some((conv, id));
            }
            Err(e) => {
                self.emit(Event::Playing(None));
                self.error(e);
                self.release_note_audio();
            }
        }
    }

    /// What plays voice messages, if open.
    fn note_player(&self) -> Option<&AudioEngine> {
        match &self.call {
            Some(c) => c.audio.as_ref(),
            None => self.notes.audio.as_ref(),
        }
    }

    fn stop_playing(&self) {
        if let Some(a) = self.note_player() {
            a.stop_playing();
        }
    }

    fn stop_voice(&mut self) {
        // both taken: `or` evaluates its argument
        let was = self
            .notes
            .playing
            .take()
            .or(self.notes.fetching.take())
            .is_some();
        self.stop_playing();
        if was {
            self.emit(Event::Playing(None));
        }
        self.release_note_audio();
    }

    /// Drop what is recorded and stop playing (a call starts).
    fn end_notes(&mut self) {
        if self.notes.recording.is_some() {
            self.stop_recording(false);
        }
        self.stop_voice();
        self.notes.finishing = None;
        self.notes.audio = None;
    }

    /// Tell the UI how far recording and playback are, a few times a second.
    fn notes_progress(&mut self) {
        if let Some((conv, _)) = self.notes.recording {
            match self.notes.audio.as_ref().and_then(|a| a.recording_ms()) {
                Some((ms, false)) => self.emit(Event::Recording(Some(RecordingView { conv, ms }))),
                // full (ten minutes): send it
                Some((_, true)) => self.stop_recording(true),
                None => self.stop_recording(false),
            }
        }
        if let Some((conv, id)) = self.notes.playing {
            match self.note_player().and_then(|a| a.playing()) {
                Some((ms, total_ms)) => self.emit(Event::Playing(Some(PlayingView {
                    conv,
                    id,
                    ms,
                    total_ms,
                }))),
                None => self.stop_voice(),
            }
        }
    }

    fn fetch_failed(&mut self, conv: ConvId, id: MsgId, reason: String) {
        if self.notes.fetching == Some((conv, id)) {
            self.notes.fetching = None;
            self.emit(Event::Playing(None));
            self.release_note_audio();
        }
        self.emit(Event::FileFailed { conv, id, reason });
    }

    fn request_bundle(&mut self, peer: IdentityKey) {
        if !self.anon_connected || !self.inflight.insert(peer) {
            return;
        }
        let req = self.st.alloc_req();
        let (net, tx) = (self.anon.clone(), self.internal_tx.clone());
        rt::spawn(async move {
            let r = net
                .request(
                    req,
                    ClientMsg::FetchBundle {
                        req,
                        identity: peer,
                    },
                    Duration::from_secs(8),
                )
                .await;
            let bundle = match r {
                Some(ServerMsg::Bundle { bundle, .. }) => bundle,
                _ => None,
            };
            let _ = tx.send(Internal::Bundle(peer, bundle));
        });
    }

    // --------------------------------------------------------------- sending

    /// Send a sealed envelope to devices, and keep it until the relay has it.
    fn enqueue(
        &mut self,
        to: Vec<IdentityKey>,
        payload: Vec<u8>,
        msg: Option<(ConvId, MsgId)>,
        ephemeral: bool,
    ) {
        if !payload_fits(payload.len()) {
            self.error("Message too large.");
            return;
        }
        for to in to.chunks(MAX_RECIPIENTS) {
            let req = self.st.alloc_req();
            let sent = self.anon.send(ClientMsg::Send {
                req,
                to: to.to_vec(),
                payload: payload.clone(),
            });
            self.st.outbox.push_back(OutboxItem {
                req,
                to: to.to_vec(),
                payload: payload.clone(),
                msg,
                created: now_millis(),
                ephemeral,
                sent,
            });
        }
        self.dirty = true;
    }

    fn send_direct(
        &mut self,
        peer: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if peer == self.me() || self.mirroring {
            return;
        }
        self.tell_sent(peer, &content);
        let devices = self.devices_of(&peer).to_vec();
        if devices.is_empty() {
            self.keep_waiting(peer, content, msg);
        } else {
            for d in devices {
                self.send_to_device(d, content.clone(), msg);
            }
        }
    }

    fn send_to_device(
        &mut self,
        device: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        if !self.st.sessions.has_session(&device) {
            self.keep_waiting(device, content, msg);
            return;
        }
        let ephemeral = is_ephemeral(&content);
        let claim = self.claim_for(&device, ephemeral);
        let person = self.owner(&device);
        let person = person.and_then(|p| self.st.people.get(&p));
        let knows = person.map_or(0, |p| p.devices.version());
        let direct = Direct {
            claim,
            knows,
            content,
        };
        let Ok(plain) = encode(&direct) else {
            return;
        };
        match self.seal_direct(&device, &plain) {
            Ok(sealed) => self.enqueue(vec![device], sealed, msg, ephemeral),
            Err(e) => self.error(format!("Could not encrypt: {e}")),
        }
    }

    /// Send `content` once the relay has given us the keys of `to`, a device
    /// or a person.
    fn keep_waiting(
        &mut self,
        to: IdentityKey,
        content: DirectContent,
        msg: Option<(ConvId, MsgId)>,
    ) {
        let queue = self.st.pending_plain.entry(to).or_default();
        queue.push_back(PendingPlain {
            content,
            created: now_millis(),
            msg,
        });
        self.dirty = true;
        self.request_keys(to);
    }

    /// Encrypt for the session with `peer`, then seal to `peer`.
    fn seal_direct(&mut self, peer: &IdentityKey, plain: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let dm = self.st.sessions.encrypt(peer, plain)?;
        let x = self
            .st
            .sessions
            .peer_x(peer)
            .ok_or(CryptoError::NoSession)?;
        let inner = encode(&dm).map_err(|_| CryptoError::Internal)?;
        seal_direct(&self.id, &x, &inner)
    }

    fn ensure_contact(&mut self, id: IdentityKey, accepted: bool) {
        if id == self.me() {
            return;
        }
        let c = self.st.contacts.entry(id).or_insert_with(|| Contact {
            name: short(&id),
            announced: None,
            picture: None,
            accepted,
            unread: 0,
            muted: false,
            pinned: false,
            lifetime: None,
            profile_sent: false,
        });
        c.accepted |= accepted;
        self.dirty = true;
        if accepted {
            self.unblock(&id);
        }
    }

    fn remove_contact(&mut self, id: IdentityKey) {
        self.st.contacts.remove(&id);
        self.forget(&ConvId::Direct(id));
        self.drop_waiting(&id);
        self.dirty = true;
        self.emit(Event::ContactRemoved(id));
    }

    fn block(&mut self, id: IdentityKey) {
        if id == self.me() || self.st.blocked.contains_key(&id) {
            return;
        }
        let contact = self.st.contacts.get(&id);
        let name = contact.map_or_else(|| short(&id), |c| c.name.clone());
        self.st.blocked.insert(id, name);
        self.remove_contact(id);
        // in a group's voice channel, their next keys are dropped
        self.media.receiver.lock().remove_sender(&id);
        if self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Direct(id))
        {
            self.leave_call();
        }
        for (call, _) in self.ringing.extract_if(|_, (from, _)| *from == id) {
            let _ = self.events.try_send(Event::IncomingCallCancelled { call });
        }
        let invitations: Vec<GroupId> = self
            .st
            .groups
            .iter()
            .filter(|(_, g)| !g.accepted && g.by == id)
            .map(|(g, _)| *g)
            .collect();
        for g in invitations {
            self.drop_group(&g);
        }
        self.emit_blocked();
    }

    fn unblock(&mut self, id: &IdentityKey) {
        if self.st.blocked.remove(id).is_some() {
            self.dirty = true;
            self.emit_blocked();
        }
    }

    fn blocked(&self) -> Vec<(IdentityKey, String)> {
        let all = self.st.blocked.iter();
        all.map(|(id, name)| (*id, name.clone())).collect()
    }

    fn emit_blocked(&self) {
        self.emit(Event::Blocked(self.blocked()));
    }

    fn send_profile_if_needed(&mut self, peer: IdentityKey) {
        let (name, picture) = (self.st.display_name.clone(), self.st.picture.clone());
        if !name.is_empty()
            && let Some(c) = self.st.contacts.get_mut(&peer)
            && c.accepted
            && !c.profile_sent
        {
            c.profile_sent = true;
            self.send_direct(peer, DirectContent::Profile { name, picture }, None);
        }
    }

    /// Our name or picture is another: tell our contacts and our groups.
    fn profile_changed(&mut self) {
        self.dirty = true;
        let contacts = self.st.contacts.iter_mut().filter(|(_, c)| c.accepted);
        let peers: Vec<IdentityKey> = contacts
            .map(|(id, c)| {
                c.profile_sent = false;
                *id
            })
            .collect();
        for p in peers {
            self.send_profile_if_needed(p);
        }
        let groups = self.st.groups.iter().filter(|(_, g)| g.accepted);
        let members = groups.flat_map(|(g, gr)| gr.state.members.iter().map(|m| (*m, *g)));
        for (m, g) in members.collect::<Vec<_>>() {
            self.tell_member(m, g, false);
        }
        self.emit(Event::Profile {
            display_name: self.st.display_name.clone(),
            picture: self.st.picture.clone(),
        });
    }

    /// Someone gave us a link: take their relay if we have none yet, or say
    /// that `who` cannot be reached from ours.
    fn use_relay_of(&mut self, theirs: Option<Relay>, who: &str) {
        match (theirs, &self.st.relay) {
            (Some(theirs), None) => {
                self.st.relay = Some(theirs);
                self.relay_changed();
            }
            (Some(theirs), Some(mine)) if theirs.addr != mine.addr => {
                self.error(format!(
                    "{who} uses the relay {}, and you use {}: you cannot reach each other \
                     until you use the same one (Settings).",
                    theirs.addr, mine.addr
                ));
            }
            _ => {}
        }
    }

    fn group_send(&mut self, g: GroupId, content: GroupContent, msg: Option<(ConvId, MsgId)>) {
        if self.mirroring {
            return;
        }
        let me = self.me();
        let Some((members, secret)) = self
            .st
            .groups
            .get(&g)
            .map(|gr| (gr.state.members.clone(), gr.state.secret))
        else {
            return;
        };
        let others: Vec<IdentityKey> = members.into_iter().filter(|m| *m != me).collect();
        // someone whose devices we do not know yet stands for them
        let (mut devices, mut unknown) = (self.other_devices(), Vec::new());
        for m in &others {
            match self.devices_of(m) {
                [] => unknown.push(*m),
                d => devices.extend_from_slice(d),
            }
        }
        let own = self.st.own_keys.entry(g).or_insert_with(|| OwnGroupKey {
            key: OwnSenderKey::generate(),
            sent_to: BTreeSet::new(),
        });
        let dist = own.key.distribution(g);
        let missing = |to: &IdentityKey| !own.sent_to.contains(to);
        let new: Vec<_> = devices.iter().copied().filter(missing).collect();
        let new_people: Vec<_> = unknown.iter().copied().filter(missing).collect();
        own.sent_to.extend(new.iter().chain(&new_people));
        for d in new {
            self.send_to_device(d, DirectContent::SenderKey(dist.clone()), None);
        }
        for p in new_people {
            self.send_direct(p, DirectContent::SenderKey(dist.clone()), None);
        }
        let Ok(plain) = encode(&content) else { return };
        let own = self.st.own_keys.get_mut(&g).unwrap();
        let gm = own.key.encrypt(g, self.id.public, &plain);
        if devices.is_empty() && unknown.is_empty() {
            if let Some((conv, id)) = msg {
                self.set_status(conv, id, MessageStatus::Sent);
            }
            return;
        }
        let Ok(inner) = encode(&gm) else { return };
        let sealed = GroupSeal::new(&secret).seal(&inner);
        for p in unknown {
            let waiting = self.st.pending_envelopes.entry(p).or_default();
            waiting.push_back(PendingEnvelope {
                payload: sealed.clone(),
                msg,
            });
            if waiting.len() > PENDING_ENVELOPES_MAX {
                waiting.pop_front();
            }
            self.dirty = true;
        }
        if !devices.is_empty() {
            self.enqueue(devices, sealed, msg, false);
        }
    }

    /// `member` is out of the group: they are heard and shown no more, and
    /// our next message there takes a new key, which they do not get.
    fn member_left(&mut self, g: &GroupId, member: &IdentityKey) {
        for d in self.devices_of(member).to_vec() {
            self.st.group_keys.remove_member(g, &d);
        }
        self.st.own_keys.remove(g);
        if let Some(v) = self.voice.get_mut(g) {
            v.remove(member);
        }
        self.dirty = true;
    }

    // -------------------------------------------------------------- commands

    fn command(&mut self, c: Command) {
        self.tell_did(&c);
        let me = self.me();
        match c {
            Command::LinkDevice => self.link_device(),
            Command::ConfirmDevice => self.confirm_device(),
            Command::CancelLinking => self.cancel_linking(),
            Command::JoinIdentity { code, name } => self.join_identity(&code, name),
            Command::RemoveDevice(key) => self.remove_device(key),
            Command::SetRelay(_) if self.st.removed => {
                self.error("This device was removed from your identity.");
            }
            Command::SetRelay(addr) => match self.st.use_relay(&addr) {
                Ok(_) => self.relay_changed(),
                Err(e) => self.error(format!("relay: {e:#}")),
            },
            Command::AcceptInvite(Invite { id, name, relay }) => {
                self.use_relay_of(relay, "This contact");
                self.command(Command::AddContact { id, name });
            }
            Command::Backup(p) => match self.st.backup(&p.0) {
                Ok(b) => self.emit(Event::Backup(b)),
                Err(e) => self.error(format!("Could not back up: {e:#}")),
            },
            Command::SetPassphrase(p) => {
                match self
                    .storage
                    .set_passphrase(p.as_ref().map(|p| p.0.as_str()))
                {
                    Ok(()) => {
                        self.dirty = true;
                        self.emit(Event::Passphrase(self.storage.sealer.has_passphrase()));
                    }
                    Err(e) => self.error(format!("Could not change the passphrase: {e:#}")),
                }
            }
            Command::SetDisplayName(n) => {
                self.st.display_name = clean(&n, 48, false);
                self.profile_changed();
            }
            Command::SetPicture(p) => {
                if p.as_ref().is_some_and(|p| !is_picture(p)) {
                    self.error("This picture cannot be used.");
                    return;
                }
                self.st.picture = p.map(Arc::new);
                self.profile_changed();
            }
            Command::AddContact { id, name } => {
                if id == me {
                    self.error("That is your own ID.");
                    return;
                }
                self.ensure_contact(id, true);
                let name = clean(&name, 48, false);
                if let Some(c) = self.st.contacts.get_mut(&id)
                    && !name.is_empty()
                {
                    c.name = name;
                }
                self.send_profile_if_needed(id);
                self.emit_contact(&id);
            }
            Command::RenameContact { id, name } => {
                let name = clean(&name, 48, false);
                if let Some(c) = self.st.contacts.get_mut(&id)
                    && !name.is_empty()
                {
                    c.name = name;
                    self.dirty = true;
                }
                self.emit_contact(&id);
            }
            Command::RemoveContact(id) => self.remove_contact(id),
            Command::Accept(ConvId::Direct(id)) => {
                if self.st.contacts.contains_key(&id) {
                    self.ensure_contact(id, true);
                    self.send_profile_if_needed(id);
                    self.emit_contact(&id);
                }
            }
            Command::Accept(ConvId::Group(g)) => {
                if let Some(gr) = self.st.groups.get_mut(&g) {
                    gr.accepted = true;
                    self.dirty = true;
                    self.emit_group(&g);
                    self.introduce(&g);
                }
            }
            Command::Block(id) => self.block(id),
            Command::Unblock(id) => self.unblock(&id),
            Command::MuteConv { conv, muted } => self.mute_conv(conv, muted),
            Command::PinConv { conv, pinned } => self.pin_conv(conv, pinned),
            Command::SetLifetime { conv, secs } => self.set_lifetime(conv, secs),
            Command::ClearHistory(conv) => self.clear_history(conv),
            Command::SetAlerts(a) => self.set_alerts(a),
            Command::MarkRead(conv) => {
                self.told.remove(&Some(conv));
                match conv {
                    ConvId::Direct(p) => {
                        if let Some(c) = self.st.contacts.get_mut(&p).filter(|c| c.unread > 0) {
                            c.unread = 0;
                            self.dirty = true;
                            self.emit_contact(&p);
                        }
                    }
                    ConvId::Group(g) => {
                        if let Some(gr) = self.st.groups.get_mut(&g).filter(|g| g.unread > 0) {
                            gr.unread = 0;
                            self.dirty = true;
                            self.emit_group(&g);
                        }
                    }
                }
            }
            Command::SendText {
                conv,
                channel,
                body,
                reply,
            } => self.send_text(conv, channel, &body, reply),
            Command::EditMessage { conv, id, body } => self.change(conv, id, Change::Edit(body)),
            Command::DeleteMessage { conv, id } => self.change(conv, id, Change::Delete),
            Command::Search(text) => self.search(text),
            Command::LoadHistory(conv) => {
                let messages = self.st.history.get(&conv).into_iter().flatten();
                let messages = messages.cloned().collect();
                self.emit(Event::History { conv, messages });
            }
            Command::React {
                conv,
                id,
                emoji,
                on,
            } => self.change(conv, id, Change::React { emoji, on }),
            Command::SendFile {
                conv,
                channel,
                name,
                data,
                caption,
                reply,
            } => self.send_file((conv, channel), name, data, caption, reply, None),
            Command::RecordVoice { conv, channel } => self.record_voice(conv, channel),
            Command::StopRecording { send } => self.stop_recording(send),
            Command::SendVoice {
                conv,
                channel,
                data,
                duration_ms,
            } => self.send_voice(conv, channel, data, duration_ms),
            Command::PlayVoice { conv, id } => self.play_voice(conv, id),
            Command::StopVoice => self.stop_voice(),
            Command::FetchFile { conv, id } => self.fetch_file(conv, id),
            Command::CreateGroup { name, members } => self.create_group(&name, members),
            Command::RenameGroup { group, name } => self.rename_group(group, &name),
            Command::SetGroupPicture { group, picture } => self.set_group_picture(group, picture),
            Command::SetGroupLink { group, on } => self.set_group_link(group, on),
            Command::JoinGroup(invite) => self.join_group(invite),
            Command::AddGroupMembers { group, members } => {
                self.edit_group(group, GroupEdit::Add(members));
            }
            Command::SetGroupAdmin {
                group,
                member,
                admin,
            } => self.set_group_admin(group, member, admin),
            Command::AddChannel { group, name } => self.add_channel(group, &name),
            Command::RemoveChannel { group, name } => {
                self.edit_group(group, GroupEdit::RemoveChannel(name));
            }
            Command::RemoveGroupMember { group, member } => self.remove_member(group, member),
            Command::LeaveGroup(g) => self.leave_group(g),
            Command::StartCall(peer) => {
                self.leave_call();
                self.ensure_contact(peer, true);
                let call: CallId = random();
                self.enter_call(
                    call,
                    ConvId::Direct(peer),
                    CallPhase::Outgoing,
                    [peer].into(),
                );
                self.send_direct(peer, DirectContent::CallInvite { call }, None);
            }
            Command::AcceptCall(call) => {
                let Some((from, _)) = self.ringing.remove(&call) else {
                    return;
                };
                self.leave_call();
                self.enter_call(call, ConvId::Direct(from), CallPhase::Active, [from].into());
            }
            Command::DeclineCall(call) => {
                if let Some((from, _)) = self.ringing.remove(&call) {
                    self.tell_own(&Own::Call(call));
                    self.send_direct(from, DirectContent::CallDecline { call }, None);
                    self.log_call(from, &call, now_millis(), false, CallEnd::Declined);
                }
            }
            Command::JoinVoice(g) => {
                let Some(gr) = self.st.groups.get(&g) else {
                    return;
                };
                let call = group_call(&gr.state);
                if self.call.as_ref().is_some_and(|c| c.id == call) {
                    return;
                }
                let members: BTreeSet<IdentityKey> = gr
                    .state
                    .members
                    .iter()
                    .copied()
                    .filter(|m| *m != me)
                    .collect();
                self.leave_call();
                self.enter_call(call, ConvId::Group(g), CallPhase::Active, members.clone());
                for m in members {
                    self.send_direct(
                        m,
                        DirectContent::VoicePresence {
                            group: g,
                            joined: true,
                        },
                        None,
                    );
                }
                let joined = true;
                self.tell_own(&Own::Voice { group: g, joined });
                self.voice.entry(g).or_default().insert(me);
                self.emit_group(&g);
            }
            Command::LeaveCall => self.leave_call(),
            Command::SetMuted(m) => {
                if let Some(c) = self.call.as_mut() {
                    c.muted = m;
                }
                self.set_mic();
                self.emit_call();
            }
            Command::SetDeafened(d) => {
                self.media.deafened.store(d, Ordering::Relaxed);
                if let Some(c) = self.call.as_mut() {
                    c.deafened = d;
                }
                self.emit_call();
            }
            Command::SetVolume { id, percent } => self.set_volume(id, percent),
            Command::SetVoiceSettings(v) => {
                if v != self.st.voice {
                    self.st.voice = v;
                    self.dirty = true;
                    self.media.voice.store(v.to_bits(), Ordering::Relaxed);
                }
                self.emit(Event::VoiceSettings(v));
            }
            Command::SetPushToTalk(p) => {
                self.st.push_to_talk = p.clone();
                self.dirty = true;
                self.set_mic();
                self.emit(Event::PushToTalk(p));
            }
            Command::Talk(down) => {
                self.talk = match self.talk {
                    _ if down => Talk::Down,
                    Talk::Down => Talk::Released(Instant::now()),
                    before => before,
                };
                self.set_mic();
            }
            Command::SetUpdates(on) => {
                self.st.updates = on;
                self.dirty = true;
            }
            Command::ListAudioDevices => crate::audio::list_devices(self.events.clone()),
            Command::SetAudioDevices(d) => {
                if d != self.st.devices {
                    let old = std::mem::replace(&mut self.st.devices, d.clone());
                    self.dirty = true;
                    if AudioEngine::RESTART_ON_DEVICE_CHANGE
                        && (&old.input, &old.output) != (&d.input, &d.output)
                    {
                        self.restart_audio();
                    }
                    if old.camera != d.camera && self.video.on(Source::Camera) {
                        self.video.start(What::Camera(d.camera.clone()));
                    }
                }
                self.emit(Event::DeviceChoice(d));
            }
            Command::ShowCamera(on) => {
                let camera = What::Camera(self.st.devices.camera.clone());
                self.show(Source::Camera, on.then_some(camera));
            }
            Command::ShowScreen(choice) => {
                let screen = choice.map(|c| match c {
                    ScreenChoice::Ask => What::Screen(None),
                    ScreenChoice::This(id) => What::Screen(Some(id)),
                });
                self.show(Source::Screen, screen);
            }
            Command::ListCameras => video::platform::list_cameras(self.events.clone()),
            Command::ListScreens => video::platform::list_screens(self.events.clone()),
            Command::Shutdown | Command::Restore { .. } => {} // seen to by `run`
        }
    }

    /// A group's call follows its secret: move to the new one if we are in
    /// the old one.
    fn follow_group_call(&mut self, g: GroupId) {
        if self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Group(g))
        {
            // our videos go on in the new one
            let shown = Source::ALL.map(|s| (s, self.media.video.shows(s)));
            let nothing = video::platform::Devices::new(
                self.media.clone(),
                Arc::default(),
                self.internal_tx.clone(),
                self.audio_enabled,
            );
            let video = std::mem::replace(&mut self.video, nothing);
            self.command(Command::JoinVoice(g));
            self.video = video;
            for (s, on) in shown {
                if self.call.is_none() {
                    self.video.stop(s);
                } else if on {
                    self.media.video.show(s, true);
                }
            }
            self.emit_call();
        }
    }

    fn drop_group(&mut self, g: &GroupId) {
        self.st.groups.remove(g);
        self.st.own_keys.remove(g);
        self.st.group_keys.remove_group(g);
        self.forget(&ConvId::Group(*g));
        self.st.pending_group.retain(|p| &p.msg.group != g);
        self.voice.remove(g);
        self.dirty = true;
        self.emit(Event::GroupRemoved(*g));
    }

    // ----------------------------------------------------------------- calls

    fn enter_call(
        &mut self,
        id: CallId,
        conv: ConvId,
        phase: CallPhase,
        allowed: BTreeSet<IdentityKey>,
    ) {
        self.tell_own(&Own::Call(id));
        self.media.reset();
        self.media.deafened.store(false, Ordering::Relaxed);
        // initial own key, (re)distributed as peers show up in the room
        self.set_media_key(1, &OwnKey::new(0), None);
        self.media.active.store(true, Ordering::Release);
        self.end_notes();
        let (audio, audio_error) = self.start_audio(true);
        self.call = Some(Call {
            id,
            room: calls::room(&id),
            seat: random(),
            conv,
            ours: phase == CallPhase::Outgoing,
            phase,
            allowed,
            in_room: BTreeSet::new(),
            keyed: BTreeSet::new(),
            epoch: 1,
            muted: false,
            deafened: false,
            audio,
            audio_error,
            started: Instant::now(),
            talking: None,
        });
        self.set_mic();
        self.join_room();
        self.emit_call();
    }

    fn set_media_key(&self, epoch: u32, key: &OwnKey, delay: Option<Duration>) {
        let me = self.me();
        self.media
            .set_sender(MediaSender::new(&me, epoch, key), delay);
        self.media
            .video
            .set_sender(me, MediaSender::video(&me, epoch, key), delay);
    }

    /// Whether the microphone is heard in the call in progress.
    fn set_mic(&self) {
        let silent = self.st.push_to_talk.on && self.talk == Talk::Up;
        let muted = self.call.as_ref().is_some_and(|c| c.muted || silent);
        self.media.muted.store(muted, Ordering::Relaxed);
    }

    fn talk_ends(&mut self) {
        if matches!(self.talk, Talk::Released(at) if at.elapsed() >= TALK_TAIL) {
            self.talk = Talk::Up;
            self.set_mic();
        }
    }

    /// Enter the room of the call in progress, or enter it again on a new
    /// connection.
    fn join_room(&self) {
        if let Some(c) = &self.call {
            self.anon.send(ClientMsg::JoinRoom {
                room: c.room,
                member: calls::member(&c.id, &self.st.me),
                seat: c.seat,
            });
        }
    }

    fn start_audio(&self, mic: bool) -> (Option<AudioEngine>, Option<String>) {
        self.apply_volumes();
        if !self.audio_enabled {
            return (None, Some("audio disabled".into()));
        }
        match AudioEngine::start(
            self.media.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            &self.st.devices,
            mic,
        ) {
            Ok(a) => (Some(a), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        }
    }

    /// Reopen the sound devices of the call in progress (new device choice).
    /// Keys, jitter buffers' peers and the room are untouched: only ~100 ms
    /// of audio is lost while the streams restart.
    fn restart_audio(&mut self) {
        let Some(c) = self.call.as_mut() else {
            return;
        };
        // release the old devices before opening the new ones
        c.audio = None;
        c.audio_error = None;
        let (audio, audio_error) = self.start_audio(true);
        if let Some(c) = self.call.as_mut() {
            c.audio = audio;
            c.audio_error = audio_error;
        }
        self.emit_call();
    }

    fn show(&mut self, source: Source, what: Option<What>) {
        if self.call.is_none() {
            return;
        }
        match what {
            Some(w) => self.video.start(w),
            None => self.video.stop(source),
        }
        self.emit_call();
    }

    fn leave_call(&mut self) {
        let Some(c) = self.call.take() else { return };
        for s in Source::ALL {
            self.video.stop(s);
        }
        self.set_mic();
        self.anon.send(ClientMsg::LeaveRoom);
        self.media.reset();
        if self.notes.playing.take().is_some() {
            self.emit(Event::Playing(None));
        }
        drop(c.audio);
        match c.conv {
            ConvId::Direct(peer) => {
                let end = match c.talking {
                    Some(since) => CallEnd::Ended {
                        secs: since.elapsed().as_secs() as u32,
                    },
                    None => {
                        self.send_direct(peer, DirectContent::CallCancel { call: c.id }, None);
                        CallEnd::Missed
                    }
                };
                self.log_call(peer, &c.id, now_millis(), c.ours, end);
            }
            ConvId::Group(g) => {
                for m in c.allowed.iter().copied() {
                    self.send_direct(
                        m,
                        DirectContent::VoicePresence {
                            group: g,
                            joined: false,
                        },
                        None,
                    );
                }
                let joined = false;
                self.tell_own(&Own::Voice { group: g, joined });
                if let Some(v) = self.voice.get_mut(&g).filter(|_| !self.mirroring) {
                    v.remove(&self.st.me);
                }
                self.emit_group(&g);
            }
        }
        self.emit_call();
    }

    /// The relay told us who is in the room. Only peers we allow (the contact,
    /// or current group members) ever receive our media key: a malicious relay
    /// cannot add an eavesdropper.
    fn room_peers(&mut self, room: RoomId, peers: Vec<MemberId>) {
        let Some(c) = self.call.as_mut().filter(|c| c.room == room) else {
            return;
        };
        let here = |id: &IdentityKey| peers.iter().any(|m| calls::is_member(&c.id, m, id));
        let now_in: BTreeSet<IdentityKey> = (c.allowed.iter().copied().filter(here))
            // the relay may say anything, a call holds no more
            .take(MAX_PROOFS)
            .collect();
        if now_in == c.in_room {
            return;
        }
        let left: Vec<IdentityKey> = c.in_room.difference(&now_in).copied().collect();
        let had_peers = !c.in_room.is_empty();
        c.in_room = now_in.clone();
        for l in &left {
            c.keyed.remove(l);
            self.media.receiver.lock().remove_sender(l);
            self.media.video.remove(l);
        }
        if !now_in.is_empty() {
            c.talking.get_or_insert_with(Instant::now);
            c.phase = CallPhase::Active;
        }
        let direct_ended = matches!(c.conv, ConvId::Direct(_)) && had_peers && now_in.is_empty();
        // rotate our key on every membership change: leavers can't listen to the
        // future, joiners can't decrypt the past
        c.epoch = c.epoch.wrapping_add(1);
        let (call, epoch, key) = (c.id, c.epoch, OwnKey::new(now_in.len()));
        self.set_media_key(epoch, &key, Some(Duration::from_millis(150)));
        for (place, p) in now_in.into_iter().enumerate() {
            let key = key.given_to(place);
            self.send_direct(p, DirectContent::CallKey { call, epoch, key }, None);
        }
        if direct_ended {
            self.emit(Event::Notice("Call ended.".into()));
            self.leave_call();
            return;
        }
        self.emit_call();
    }

    // -------------------------------------------------------------- receiving

    /// A sealed envelope from the relay, which does not say who sent it nor
    /// whether it is a group message: a group of ours, by its hint, or else
    /// a direct message to us.
    fn deliver(&mut self, ts: u64, payload: Vec<u8>) {
        if let Some(gm) = self.st.open_group(&payload) {
            self.group_message(gm, ts);
            return;
        }
        if self.answered(&payload) {
            return;
        }
        match open_direct(&self.id, &payload) {
            Ok(opened) => self.open_session(ts, opened),
            // or a group whose invite has not arrived yet
            Err(_) => {
                self.st.keep_sealed(PendingSealed { ts, payload });
                self.dirty = true;
            }
        }
    }

    fn open_session(&mut self, ts: u64, opened: Opened) {
        let device = opened.sender;
        let Ok(dm) = decode::<DirectMessage>(&opened.inner) else {
            return;
        };
        match self
            .st
            .sessions
            .decrypt(&self.id, &mut self.st.prekeys, &device, &dm)
        {
            Ok(plain) => {
                if let Ok(Direct {
                    claim,
                    knows,
                    content,
                }) = decode(&plain)
                {
                    match self.speaker(&device, claim) {
                        // each device writes in groups with its own key
                        Some(_) if let DirectContent::SenderKey(d) = &content => {
                            self.sender_key(device, d);
                        }
                        Some(from) if from == self.me() => {
                            if let DirectContent::Own(own) = content {
                                self.own(device, ts, own);
                            }
                        }
                        Some(from) => {
                            self.st.heard.insert(device, knows);
                            self.pass_on(from, &content, knows);
                            self.direct(from, ts, content);
                        }
                        None => tracing::debug!("a device of nobody: {}", short(&device)),
                    }
                }
            }
            Err(CryptoError::Duplicate) => {}
            Err(e) => {
                tracing::debug!("undecryptable direct message from {}: {e}", short(&device))
            }
        }
    }

    fn group_message(&mut self, gm: GroupMessage, ts: u64) {
        // the relay's name for them is their device
        let from = self.owner(&gm.sender);
        let group = self.st.groups.get(&gm.group);
        let member = |p: &IdentityKey| group.is_some_and(|g| g.state.members.contains(p));
        let from = from.filter(member);
        let (from, result) = match from {
            Some(p) => (p, self.st.group_keys.decrypt(&gm)),
            None => (gm.sender, Err(CryptoError::NoSession)),
        };
        match result {
            // read all the same: their key moves on with each message
            Ok(_) if self.st.blocked.contains_key(&from) => {}
            Ok(plain) => {
                if let Ok(content) = decode(&plain) {
                    if from != self.me() {
                        self.pass_on_group(gm.group, &gm.sender, from, &content);
                    }
                    self.group_content(gm.group, from, ts, content);
                }
            }
            Err(CryptoError::NoSession) => {
                // the sender key (or group invite) has not arrived yet
                self.st
                    .pending_group
                    .push_back(PendingGroup { msg: gm, ts });
                while self.st.pending_group.len() > PENDING_GROUP_MAX {
                    self.st.pending_group.pop_front();
                }
            }
            Err(e) => tracing::debug!("group message rejected: {e}"),
        }
    }

    /// `from`, a member, says `content` in `g`: we do too, from another
    /// device.
    fn group_content(&mut self, g: GroupId, from: IdentityKey, ts: u64, content: GroupContent) {
        let conv = ConvId::Group(g);
        match content {
            GroupContent::Message { channel, message } => {
                let channels = &self.st.groups[&g].state.channels;
                let there = channels.contains(&channel);
                let channel = there.then_some(channel);
                let channel = channel.unwrap_or_else(|| channels[0].clone());
                if from == self.me() {
                    self.said_elsewhere(conv, Some(channel), message);
                } else {
                    self.incoming(conv, Some(channel), from, ts, message);
                }
            }
            GroupContent::Change { id, change } => {
                self.changed(conv, from, id, &change);
            }
        }
    }

    fn retry_pending_group(&mut self) {
        for (ts, gm) in self.st.take_openable() {
            self.group_message(gm, ts);
        }
        let pending: Vec<PendingGroup> = self.st.pending_group.drain(..).collect();
        for p in pending {
            self.group_message(p.msg, p.ts);
        }
    }

    fn sender_key(&mut self, device: IdentityKey, d: &SenderKeyDistribution) {
        self.st.group_keys.add(device, d);
        self.dirty = true;
        self.retry_pending_group();
    }

    /// `c` arrives from a device of `from`.
    fn direct(&mut self, from: IdentityKey, ts: u64, c: DirectContent) {
        let me = self.me();
        if from == me || self.st.ignores(&from, &c) {
            return;
        }
        match c {
            DirectContent::Message(m) => self.incoming(ConvId::Direct(from), None, from, ts, m),
            DirectContent::Change { id, change } => {
                self.changed(ConvId::Direct(from), from, id, &change);
            }
            DirectContent::Profile { name, picture } => {
                self.ensure_contact(from, false);
                let name = clean(&name, 48, false);
                if let Some(c) = self.st.contacts.get_mut(&from) {
                    if !c.accepted && c.name == short(&from) && !name.is_empty() {
                        c.name = format!("{name} (?)");
                    }
                    c.announced = (!name.is_empty()).then_some(name);
                    c.picture = picture.filter(|p| is_picture(p));
                }
                self.send_profile_if_needed(from);
                self.emit_contact(&from);
            }
            DirectContent::Member {
                group,
                name,
                picture,
                hello,
            } => self.member(from, group, Person { name, picture }, hello),
            DirectContent::Devices => {} // the claim was enough
            DirectContent::Own(_) => {}  // it is not one of ours
            DirectContent::Restored => self.peer_restored(from),
            DirectContent::Lifetime(secs) => self.peer_lifetime(from, secs),
            DirectContent::GroupState(state) => self.group_state(from, state),
            DirectContent::GroupLeave { group } => self.left_group(from, group),
            DirectContent::Join { group, link } => self.asked_to_join(from, group, link),
            DirectContent::JoinRefused { group } => self.join_refused(from, group),
            // that of a device: see [`Engine::open_session`]
            DirectContent::SenderKey(_) => {}
            DirectContent::CallInvite { call } => {
                if !self.st.trusts(&from) {
                    return; // only accepted contacts may ring us
                }
                if now_millis().saturating_sub(ts) > RING_TIMEOUT.as_millis() as u64 {
                    // delivered after being offline
                    self.log_call(from, &call, ts, false, CallEnd::Missed);
                    return;
                }
                self.ringing.insert(call, (from, Instant::now()));
                self.emit(Event::IncomingCall { call, from });
                self.ring();
            }
            DirectContent::CallCancel { call } => {
                if self.ringing.get(&call).is_some_and(|(f, _)| *f == from) {
                    self.stop_ringing(call, CallEnd::Missed);
                }
            }
            DirectContent::CallDecline { call } => {
                if self
                    .call
                    .as_ref()
                    .is_some_and(|c| c.id == call && c.conv == ConvId::Direct(from))
                {
                    self.log_call(from, &call, now_millis(), true, CallEnd::Declined);
                    self.emit(Event::Notice("Call declined.".into()));
                    self.leave_call();
                }
            }
            DirectContent::CallKey { call, epoch, key } => {
                let Some(c) = self
                    .call
                    .as_mut()
                    .filter(|c| c.id == call && c.allowed.contains(&from))
                else {
                    return;
                };
                self.media.receiver.lock().add_key(from, epoch, &key);
                if c.keyed.insert(from) {
                    c.talking.get_or_insert_with(Instant::now);
                    c.phase = CallPhase::Active;
                    self.emit_call();
                }
            }
            DirectContent::VoicePresence { group, joined } => {
                let ok = self
                    .st
                    .groups
                    .get(&group)
                    .is_some_and(|g| g.state.members.contains(&from));
                if !ok {
                    return;
                }
                let v = self.voice.entry(group).or_default();
                if joined {
                    v.insert(from);
                } else {
                    v.remove(&from);
                }
                self.emit_group(&group);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bench::Bench;
    use super::*;

    const PEER: IdentityKey = [2; 32];

    impl Bench {
        /// What the anonymous session was asked to send so far.
        async fn sent(&mut self) -> Vec<ClientMsg> {
            // requests are sent from tasks of their own
            tokio::task::yield_now().await;
            let all = std::iter::from_fn(|| self.anon_out.try_recv().ok());
            // each connection sends our devices
            all.filter(|m| !matches!(m, ClientMsg::PutRecord { .. }))
                .collect()
        }
    }

    fn connected() -> NetEvent {
        NetEvent::Connected {
            one_time_remaining: 0,
            has_bundle: false,
            tcp: false,
        }
    }

    fn offline() -> NetEvent {
        NetEvent::Offline {
            retry_in_ms: Some(0),
            reason: String::new(),
        }
    }

    // random as real ones are: CodeQL takes a fixed one for a hard-coded salt
    static OTHER: std::sync::LazyLock<IdentityKey> = std::sync::LazyLock::new(random);

    /// Our group with `PEER`, its administrator, and `OTHER`.
    fn group(b: &Bench) -> GroupState {
        group_of(b, PEER)
    }

    fn group_of(b: &Bench, admin: IdentityKey) -> GroupState {
        GroupState {
            id: [1; 16],
            secret: [1; 32],
            ..GroupState::new("team".into(), admin, vec![PEER, *OTHER, b.e.me()])
        }
    }

    fn members(b: &Bench) -> &[IdentityKey] {
        &b.e.st.groups[&[1; 16]].state.members
    }

    #[tokio::test]
    async fn a_message_from_a_clock_ahead_is_dated_when_the_relay_got_it() {
        let mut b = Bench::new("clock");
        for (n, sent) in [(1, 900), (2, u64::MAX)] {
            let (id, body) = ([n; 16], String::new());
            let m = Message::text(id, sent, body);
            b.e.direct(PEER, 1000, DirectContent::Message(m));
        }
        let dates = b.e.st.history[&ConvId::Direct(PEER)].iter().map(|m| m.ts);
        assert_eq!(dates.collect::<Vec<_>>(), [900, 1000]);
    }

    #[tokio::test]
    async fn a_group_state_that_makes_no_sense_is_refused_or_repaired() {
        let mut b = Bench::new("state");
        let mut state = group(&b);
        let refused: [fn(&mut GroupState); 5] = [
            |s| s.admins[0].changes = now_millis() + 25 * 3600 * 1000,
            |s| s.channels = vec![" ".into()],
            |s| s.members.retain(|m| *m != PEER),
            |s| s.admins[0].active = false,
            |s| s.admins.push(s.admins[0].clone()),
        ];
        for change in refused {
            let mut state = state.clone();
            change(&mut state);
            b.e.direct(PEER, 0, DirectContent::GroupState(state.clone()));
            assert!(b.e.st.groups.is_empty(), "{state:?}");
        }
        state.admins[0].changes = now_millis();
        state.picture = Some(Arc::new(vec![0; 9]));
        state.members.extend([*OTHER, PEER]);
        b.e.direct(PEER, 0, DirectContent::GroupState(state));
        assert_eq!(members(&b), [PEER, *OTHER, b.e.me()], "each once");
        assert_eq!(b.state().picture, None, "not a picture");
    }

    #[tokio::test]
    async fn the_last_administrator_who_leaves_names_another() {
        let mut b = Bench::new("last-admin");
        let me = b.e.me();
        let group = b.join_group(true);
        b.e.command(Command::LeaveGroup(group));
        let told = b.waiting(PEER);
        let [
            DirectContent::GroupState(s),
            DirectContent::GroupLeave { .. },
        ] = &told[..]
        else {
            panic!("{told:?}");
        };
        assert_eq!(s.active().collect::<Vec<_>>(), [&me, &PEER]);
        assert!(b.e.st.groups.is_empty());
        b.waiting(*OTHER);

        // the other side of it, where they named nobody: it falls to us
        for ours in [false, true] {
            let mut state = group_of(&b, PEER);
            if ours {
                state.members = vec![PEER, me, *OTHER];
            }
            let g = Group::new(state, PEER, true);
            b.e.st.groups.insert(group, g);
            b.e.direct(PEER, 0, DirectContent::GroupLeave { group });
            let first = if ours { me } else { *OTHER };
            assert_eq!(b.state().active().collect::<Vec<_>>(), [&first]);
            assert_eq!(b.state().secret != [1; 32], ours, "ours to renew");
            assert_eq!(b.waiting(*OTHER).len(), usize::from(ours));
        }
    }

    #[tokio::test]
    async fn who_leaves_a_group_leaves_its_voice_channel() {
        let mut b = Bench::new("ghost");
        let (group_id, me) = ([1; 16], b.e.me());
        let leave = DirectContent::GroupLeave { group: group_id };
        // removed by the admin, by us as the admin, or gone on their own
        for how in 0..3 {
            b.e.st.groups.clear();
            let mut state = group(&b);
            b.e.direct(PEER, 0, DirectContent::GroupState(state.clone()));
            b.e.direct(
                *OTHER,
                0,
                DirectContent::VoicePresence {
                    group: group_id,
                    joined: true,
                },
            );
            assert!(b.e.voice[&group_id].contains(&*OTHER));
            state.admins[0].changes = 2;
            match how {
                0 => {
                    state.members.remove(1);
                    b.e.direct(PEER, 0, DirectContent::GroupState(state));
                }
                1 => {
                    state.set_admin(me, true);
                    b.e.direct(PEER, 0, DirectContent::GroupState(state));
                    b.e.command(Command::RemoveGroupMember {
                        group: group_id,
                        member: *OTHER,
                    });
                }
                _ => b.e.direct(*OTHER, 0, leave.clone()),
            }
            assert_eq!(members(&b), [PEER, me]);
            assert!(b.e.voice[&group_id].is_empty(), "case {how}");
        }
    }

    #[tokio::test]
    async fn a_voice_message_plays_once_downloaded_unless_stopped() {
        let mut b = Bench::new("voice");
        let (conv, id, blob) = (ConvId::Direct(PEER), MsgId::default(), [1; 16]);
        let file = FileRef {
            blob,
            key: [1; 32],
            size: 1,
            name: String::new(),
            mime: String::new(),
            dims: None,
            duration_ms: Some(1),
        };
        b.e.st.files.insert(id, file);
        for stopped in [true, false] {
            b.e.files = MemoryCache::default();
            b.e.command(Command::PlayVoice { conv, id });
            if stopped {
                b.e.command(Command::StopVoice);
            }
            b.e.internal(Internal::Fetched {
                conv,
                id,
                blob,
                result: Ok(vec![0]),
                from_disk: true,
            });
            let events: Vec<_> = std::iter::from_fn(|| b.events.try_recv().ok()).collect();
            assert!(events.iter().any(|e| matches!(e, Event::File { .. })));
            // playing fails here, without sound devices
            let played = events.iter().any(|e| matches!(e, Event::Error(_)));
            assert_eq!(played, !stopped, "{events:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_prekey_is_replaced_once_connected() {
        let mut b = Bench::new("rotation");
        let current = |b: &Bench| b.e.st.prekeys.signed_prekey(&b.e.id).id;
        b.e.st.prekeys.rotate_signed(0);
        let old = current(&b);
        b.e.maintenance(now_millis());
        assert_eq!(current(&b), old, "nobody would learn the new one");
        b.e.net_event(connected());
        b.e.maintenance(now_millis());
        let new = current(&b);
        assert_ne!(new, old);
        b.e.maintenance(now_millis());
        assert_eq!(current(&b), new, "it is recent");
    }

    #[tokio::test]
    async fn the_whole_outbox_is_sent_again_when_the_session_is_back() {
        let mut b = Bench::new("outbox");
        for n in 0..3 {
            b.e.enqueue(vec![PEER], vec![n], None, false);
        }
        assert_eq!(b.sent().await.len(), 3);
        b.e.anon_event(offline());
        b.e.anon_event(connected());
        let again: Vec<_> = b
            .sent()
            .await
            .into_iter()
            .map(|m| match m {
                ClientMsg::Send { payload, .. } => payload,
                m => panic!("{m:?}"),
            })
            .collect();
        assert_eq!(again, [[0], [1], [2]], "all of them, in order");
    }

    #[tokio::test]
    async fn a_message_is_sent_once_per_connection_unless_refused() {
        let mut b = Bench::new("once");
        // the signed-in session has no part in it
        for signed_in in [false, true] {
            b.e.connected = signed_in;
            b.e.anon_event(connected());
            b.e.enqueue(vec![PEER], vec![1], None, false);
            assert_eq!(b.sent().await.len(), 1);
            b.e.maintenance(now_millis());
            assert_eq!(b.sent().await.len(), 0, "on its way");
            let req = b.e.st.outbox[0].req;
            b.e.server_msg(ServerMsg::Error {
                req,
                code: ErrorCode::RateLimited,
            });
            b.e.maintenance(now_millis());
            assert_eq!(b.sent().await.len(), 1, "signed in: {signed_in}");
            b.e.anon_event(offline());
            b.e.maintenance(now_millis());
            assert_eq!(b.sent().await.len(), 0, "offline");
            b.e.anon_event(connected());
            assert_eq!(b.sent().await.len(), 1, "a new connection");
            b.e.server_msg(ServerMsg::Sent { req });
            b.e.anon_event(offline());
        }
    }

    // saving the new one-time keys needs a runtime with threads
    #[tokio::test(flavor = "multi_thread")]
    async fn the_anonymous_session_follows_the_signed_in_one() {
        let mut b = Bench::new("order");
        let to = |b: &Bench, addr, pin: Option<u8>| {
            let pins: Vec<_> = pin.iter().map(|p| [*p; 32]).collect();
            b.e.anon.targets(addr, &pins)
        };
        b.e.command(Command::SetRelay("one:1".into()));
        assert!(!to(&b, "one:1", None), "not before");
        b.e.net.learn(vec![[1; 32]]);
        b.e.net_event(NetEvent::Pins);
        assert!(!to(&b, "one:1", Some(1)), "nor when the pin is learnt");
        b.e.net_event(connected());
        assert!(to(&b, "one:1", Some(1)), "with the pin just learnt");
        assert!(!to(&b, "one:1", None) && !to(&b, "two:2", Some(1)));
        b.e.net.learn(vec![[2; 32]]);
        b.e.net_event(NetEvent::Pins);
        assert!(to(&b, "one:1", Some(2)), "renewed certificates");
        b.e.command(Command::SetRelay("two:2".into()));
        assert!(!to(&b, "one:1", Some(2)), "still on the previous relay");
        b.e.net_event(NetEvent::Pins); // sent by the connection just left
        b.e.net_event(offline());
        b.e.net_event(connected());
        assert!(to(&b, "two:2", None));
    }

    #[tokio::test]
    async fn a_bundle_is_asked_for_once_per_connection() {
        let fetches = |sent: Vec<ClientMsg>| {
            sent.iter()
                .filter(|m| matches!(m, ClientMsg::FetchBundle { identity: PEER, .. }))
                .count()
        };
        let mut b = Bench::new("bundle");
        b.e.request_bundle(PEER);
        assert_eq!(fetches(b.sent().await), 0, "offline");
        b.e.anon_event(connected());
        b.e.request_bundle(PEER);
        b.e.request_bundle(PEER);
        assert_eq!(fetches(b.sent().await), 1, "one request in flight");
        b.e.anon_event(offline());
        b.e.request_bundle(PEER);
        assert_eq!(fetches(b.sent().await), 0, "offline again");
        b.e.anon_event(connected());
        b.e.request_bundle(PEER);
        assert_eq!(fetches(b.sent().await), 1, "the lost request is repeated");
    }
    impl Bench {
        /// What the user was told since the last call.
        fn told(&mut self) -> Vec<Event> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }

        /// What `peer`, whose keys we do not have, is to be sent since the
        /// last call.
        fn waiting(&mut self, peer: IdentityKey) -> Vec<DirectContent> {
            let queue = self.e.st.pending_plain.remove(&peer);
            queue.into_iter().flatten().map(|p| p.content).collect()
        }

        /// Whether the profile was to be saved.
        fn changed(&mut self) -> bool {
            std::mem::take(&mut self.e.dirty)
        }

        /// The names `ids` go by in the call in progress.
        fn names(&self, ids: &[IdentityKey]) -> Vec<MemberId> {
            let call = self.e.call.as_ref().unwrap().id;
            ids.iter().map(|id| calls::member(&call, id)).collect()
        }

        /// The relay says who is in the room of the call in progress.
        fn in_room(&mut self, ids: &[IdentityKey]) {
            let (room, names) = (self.e.call.as_ref().unwrap().room, self.names(ids));
            self.e.room_peers(room, names);
        }

        /// In [`group`], as its admin if `ours`.
        fn join_group(&mut self, ours: bool) -> GroupId {
            let admin = if ours { self.e.me() } else { PEER };
            let state = group_of(self, admin);
            let id = state.id;
            self.e.st.groups.insert(id, Group::new(state, admin, true));
            id
        }

        fn state(&self) -> &GroupState {
            &self.e.st.groups[&[1; 16]].state
        }

        /// How many times we changed the group.
        fn our_changes(&self) -> u64 {
            self.state().changes_of(&self.e.me())
        }

        fn contact(&self, id: IdentityKey) -> &Contact {
            &self.e.st.contacts[&id]
        }

        fn send_text(&mut self, conv: ConvId, body: &str) {
            self.e.command(Command::SendText {
                conv,
                channel: None,
                body: body.into(),
                reply: None,
            });
        }

        fn receive_text(&mut self, from: IdentityKey) {
            let (id, body) = (random(), "hello".into());
            let text = DirectContent::Message(Message::text(id, 0, body));
            self.e.direct(from, 0, text);
        }

        fn statuses(&self, conv: ConvId) -> Vec<MessageStatus> {
            self.e.st.history[&conv].iter().map(|m| m.status).collect()
        }
    }

    fn failed(events: &[Event]) -> bool {
        events.iter().any(|e| matches!(e, Event::Error(_)))
    }

    fn noticed(events: &[Event], what: &str) -> bool {
        events
            .iter()
            .any(|e| matches!(e, Event::Notice(n) if n == what))
    }

    fn profiles(sent: &[DirectContent]) -> usize {
        sent.iter()
            .filter(|c| matches!(c, DirectContent::Profile { .. }))
            .count()
    }

    #[test]
    fn text_keeps_its_line_breaks_only_where_there_are_lines() {
        assert_eq!(clean(" a\n\tb\u{7} ", 10, true), "a\n\tb");
        assert_eq!(clean(" a\n\tb\u{7} ", 10, false), "ab");
        assert_eq!(clean("abc", 2, true), "ab");
    }

    #[tokio::test]
    async fn signals_too_old_to_matter_are_dropped_and_messages_kept() {
        let mut b = Bench::new("stale");
        let call = [1; 32];
        for ephemeral in [true, false] {
            b.e.enqueue(vec![PEER], vec![1], None, ephemeral);
        }
        b.e.send_direct(PEER, DirectContent::CallInvite { call }, None);
        b.e.send_direct(*OTHER, DirectContent::CallInvite { call }, None);
        let (name, picture) = ("me".into(), None);
        b.e.send_direct(*OTHER, DirectContent::Profile { name, picture }, None);
        b.e.st.outbox.iter_mut().for_each(|o| o.created = 1000);
        let waiting = b.e.st.pending_plain.values_mut().flatten();
        waiting.for_each(|p| p.created = 1000);
        let left = |b: &Bench| (b.e.st.outbox.len(), b.e.st.pending_plain.len());
        b.changed();
        b.e.maintenance(1000 + EPHEMERAL_TTL_MS - 1);
        assert_eq!((left(&b), b.changed()), ((2, 2), false));
        b.e.maintenance(1000 + EPHEMERAL_TTL_MS);
        assert_eq!((left(&b), b.changed()), ((1, 1), true));
        assert!(!b.e.st.outbox[0].ephemeral);
        assert_eq!(profiles(&b.waiting(*OTHER)), 1);
    }

    #[tokio::test]
    async fn a_call_nobody_answers_ends() {
        let mut b = Bench::new("no-answer");
        let long_ago = Instant::now().checked_sub(RING_TIMEOUT).unwrap();
        let call = [1; 32];
        b.e.ensure_contact(PEER, true);
        b.e.direct(PEER, now_millis(), DirectContent::CallInvite { call });
        b.e.command(Command::StartCall(PEER));
        b.told();
        b.e.maintenance(now_millis());
        assert!(b.told().is_empty(), "they still ring");
        b.e.ringing.get_mut(&call).unwrap().1 = long_ago;
        b.e.call.as_mut().unwrap().started = long_ago;
        b.e.maintenance(now_millis());
        let told = b.told();
        assert!(noticed(&told, "No answer."));
        let cancelled =
            |e: &Event| matches!(e, Event::IncomingCallCancelled { call: c } if *c == call);
        assert!(told.iter().any(cancelled));
        assert!(b.e.call.is_none() && b.e.ringing.is_empty());

        b.e.command(Command::StartCall(PEER));
        b.e.call.as_mut().unwrap().started = long_ago;
        b.in_room(&[PEER]);
        b.e.maintenance(now_millis());
        assert!(b.e.call.is_some(), "answered");
    }

    // saving the new one-time keys needs a runtime with threads
    #[tokio::test(flavor = "multi_thread")]
    async fn the_relay_gets_one_time_keys_when_it_runs_low() {
        let mut b = Bench::new("one-time");
        let cases = [
            (MIN_ONE_TIME, true, 0),
            (MIN_ONE_TIME - 1, true, ONE_TIME_BATCH),
            // it lost them: those we had are of no use
            (MIN_ONE_TIME, false, ONE_TIME_BATCH),
        ];
        for (one_time_remaining, has_bundle, sent) in cases {
            b.e.st.prekeys.clear_one_time();
            b.e.st.prekeys.generate_one_time(1);
            b.e.net_event(NetEvent::Connected {
                one_time_remaining,
                has_bundle,
                tcp: false,
            });
            let kept = usize::from(has_bundle);
            assert_eq!(b.e.st.prekeys.one_time_count(), kept + sent);
            let uploads = std::iter::from_fn(|| b.out.try_recv().ok())
                .filter(|m| matches!(m, ClientMsg::UploadOneTime { .. }));
            assert_eq!(uploads.count(), sent / ONE_TIME_BATCH);
        }
    }

    #[tokio::test]
    async fn the_relay_s_answer_is_for_the_message_it_names() {
        let mut b = Bench::new("answers");
        let conv = ConvId::Direct(PEER);
        for _ in 0..3 {
            b.send_text(conv, "hello");
        }
        let ids: Vec<_> = b.e.st.history[&conv].iter().map(|m| m.id).collect();
        for id in ids {
            b.e.enqueue(vec![PEER], vec![1], Some((conv, id)), false);
        }
        let reqs: Vec<_> = b.e.st.outbox.iter().map(|o| o.req).collect();
        b.told();
        b.e.server_msg(ServerMsg::Sent { req: reqs[1] });
        use MessageStatus::{Pending, Sent};
        assert_eq!(b.statuses(conv), [Pending, Sent, Pending]);
        let code = ErrorCode::BadRequest;
        b.e.server_msg(ServerMsg::Error { req: reqs[2], code });
        assert!(failed(&b.told()));
        assert_eq!(b.e.st.outbox.len(), 1);
        assert_eq!(b.e.st.outbox[0].req, reqs[0]);
    }

    #[tokio::test]
    async fn a_full_voice_channel_ends_the_call() {
        let mut b = Bench::new("full");
        b.e.command(Command::StartCall(PEER));
        b.told();
        let code = ErrorCode::BadRequest;
        b.e.server_msg(ServerMsg::Error { req: 0, code });
        assert!(b.e.call.is_some() && b.told().is_empty());
        let code = ErrorCode::RoomFull;
        b.e.server_msg(ServerMsg::Error { req: 0, code });
        assert!(b.e.call.is_none() && failed(&b.told()));
    }

    #[tokio::test]
    async fn the_keys_of_someone_else_are_not_used() {
        let mut b = Bench::new("keys");
        let id = Identity::generate();
        let bundle = PrekeyBundle {
            identity: id.public,
            identity_x: id.x.public,
            identity_x_sig: id.x_sig,
            signed_prekey: State::new(id.to_secret(), now_millis())
                .prekeys
                .signed_prekey(&id),
            one_time: None,
        };
        let bundle = Some(Box::new(bundle));
        b.e.internal(Internal::Bundle(PEER, bundle.clone()));
        assert!(!b.e.st.sessions.has_session(&id.public));
        b.send_text(ConvId::Direct(id.public), "hello");
        b.e.internal(Internal::Bundle(id.public, bundle));
        assert!(b.e.st.sessions.has_session(&id.public));
        assert_eq!(b.sent().await.len(), 1);
    }

    #[tokio::test]
    async fn a_file_of_the_maximum_size_is_sent() {
        let mut b = Bench::new("size");
        for (more, uploads) in [(1, 0), (0, 1)] {
            b.e.command(Command::SendFile {
                conv: ConvId::Direct(PEER),
                channel: None,
                name: String::new(),
                data: vec![0; MAX_FILE as usize + more],
                caption: String::new(),
                reply: None,
            });
            assert_eq!(b.e.uploads.len(), uploads);
            assert_eq!(failed(&b.told()), uploads == 0);
        }
    }

    #[tokio::test]
    async fn only_who_we_write_to_gets_our_name_and_once() {
        let mut b = Bench::new("profile");
        b.send_text(ConvId::Direct(PEER), "hello");
        assert_eq!(profiles(&b.waiting(PEER)), 0, "we have no name");
        b.e.command(Command::SetDisplayName("me".into()));
        assert_eq!(profiles(&b.waiting(PEER)), 1);
        b.send_text(ConvId::Direct(PEER), "hello");
        assert_eq!(profiles(&b.waiting(PEER)), 0, "they have it");
        b.receive_text(*OTHER);
        assert!(!b.contact(*OTHER).accepted);
        b.e.command(Command::SetDisplayName("still me".into()));
        assert!(b.waiting(*OTHER).is_empty(), "a stranger");
        assert_eq!(profiles(&b.waiting(PEER)), 1, "the new name");
        b.send_text(ConvId::Direct(*OTHER), "hello");
        assert_eq!(profiles(&b.waiting(*OTHER)), 1);
        b.receive_text(*OTHER);
        assert!(b.contact(*OTHER).accepted, "for good");
    }

    #[tokio::test]
    async fn a_stranger_is_shown_under_the_name_they_give_with_a_doubt() {
        let mut b = Bench::new("names");
        let id = identity_to_string(&PEER);
        let profile = |name: &str| DirectContent::Profile {
            name: name.into(),
            picture: None,
        };
        b.e.direct(PEER, 0, profile(""));
        assert_eq!(b.contact(PEER).name, id[..8]);
        assert_eq!(b.contact(PEER).announced, None);
        b.e.direct(PEER, 0, profile("Ann"));
        assert_eq!(b.contact(PEER).name, "Ann (?)");
        assert_eq!(b.contact(PEER).announced.as_deref(), Some("Ann"));
        b.e.direct(PEER, 0, profile("Bob"));
        assert_eq!(b.contact(PEER).name, "Ann (?)", "no second chance");
        // a contact keeps the name we know them by
        b.e.ensure_contact(*OTHER, true);
        b.e.direct(*OTHER, 0, profile("Ann"));
        assert_eq!(b.contact(*OTHER).name, short(&OTHER));
    }

    #[tokio::test]
    async fn an_invite_gives_a_first_relay_and_warns_of_another() {
        let mut b = Bench::new("invite");
        let relay = |addr: &str| {
            let (addr, pins) = (addr.into(), vec![]);
            Some(Relay { addr, pins })
        };
        let accept = |b: &mut Bench, relay| {
            let (id, name) = (PEER, "Ann".into());
            b.e.command(Command::AcceptInvite(Invite { id, name, relay }));
            failed(&b.told())
        };
        assert!(!accept(&mut b, None) && b.e.st.relay.is_none());
        assert!(!accept(&mut b, relay("one:1")));
        assert!(!accept(&mut b, relay("one:1")), "ours");
        assert!(accept(&mut b, relay("two:2")));
        assert_eq!(b.e.st.relay, relay("one:1"));
        assert_eq!(b.contact(PEER).name, "Ann");
    }

    #[tokio::test]
    async fn a_contact_is_named_and_renamed_but_never_left_without_a_name() {
        let mut b = Bench::new("rename");
        let me = b.e.me();
        let add = |id, name: &str| Command::AddContact {
            id,
            name: name.into(),
        };
        let rename = |name: &str| Command::RenameContact {
            id: PEER,
            name: name.into(),
        };
        b.e.command(add(me, "me"));
        assert!(failed(&b.told()) && b.e.st.contacts.is_empty());
        for (command, name) in [
            (add(PEER, ""), short(&PEER)),
            (add(PEER, "Ann"), "Ann".into()),
            (add(PEER, " "), "Ann".into()),
            (rename("Bob"), "Bob".into()),
            (rename(" "), "Bob".into()),
        ] {
            b.e.command(command);
            assert!(!failed(&b.told()));
            assert_eq!(b.contact(PEER).name, name);
        }
    }

    #[tokio::test]
    async fn reading_a_conversation_is_told_once() {
        let mut b = Bench::new("read");
        let g = b.join_group(false);
        let mut key = OwnSenderKey::generate();
        b.knows(PEER);
        b.e.sender_key(PEER, &key.distribution(g));
        for _ in 0..2 {
            b.receive_text(PEER);
            let text = GroupContent::Message {
                channel: "nowhere".into(),
                message: Message::text(random(), 0, "hello".into()),
            };
            let m = key.encrypt(g, PEER, &encode(&text).unwrap());
            b.e.group_message(m, 0);
        }
        assert_eq!(b.contact(PEER).unread, 2);
        assert_eq!(b.e.st.groups[&g].unread, 2);
        let channel = b.e.st.history[&ConvId::Group(g)][0].channel.clone();
        assert_eq!(channel.as_deref(), Some("general"), "one there is");
        for conv in [ConvId::Direct(PEER), ConvId::Group(g)] {
            b.told();
            b.changed();
            b.e.command(Command::MarkRead(conv));
            assert_eq!((b.told().len(), b.changed()), (1, true));
            b.e.command(Command::MarkRead(conv));
            assert_eq!((b.told().len(), b.changed()), (0, false));
        }
        assert_eq!(b.contact(PEER).unread, 0);
        assert_eq!(b.e.st.groups[&g].unread, 0);
    }

    #[tokio::test]
    async fn a_group_holds_each_member_once_and_no_more_than_the_relay_serves() {
        let mut b = Bench::new("create");
        let me = b.e.me();
        let crowd = || (0..MAX_RECIPIENTS).map(|_| random()).collect::<Vec<_>>();
        let create = |b: &mut Bench, members| {
            b.e.st.groups.clear();
            let name = String::new();
            b.e.command(Command::CreateGroup { name, members });
            let gr = b.e.st.groups.values().next().unwrap();
            (gr.state.id, gr.state.members.clone())
        };
        let (_, members) = create(&mut b, crowd());
        assert_eq!(members.len(), MAX_RECIPIENTS);
        let (group, members) = create(&mut b, vec![me, PEER, PEER]);
        assert_eq!(members, [me, PEER]);
        let add = |members| Command::AddGroupMembers { group, members };
        b.e.command(add(vec![PEER, *OTHER, *OTHER]));
        let state = &b.e.st.groups[&group].state;
        assert_eq!(state.members, [me, PEER, *OTHER]);
        assert_eq!(state.changes_of(&me), 2);
        b.e.command(add(crowd()));
        let state = &b.e.st.groups[&group].state;
        assert_eq!(state.members.len(), MAX_RECIPIENTS);
    }

    #[tokio::test]
    async fn only_an_administrator_changes_a_group() {
        let mut b = Bench::new("rights");
        let me = b.e.me();
        let group = b.join_group(false);
        let before = b.state().clone();
        for command in [
            Command::AddGroupMembers {
                group,
                members: vec![random()],
            },
            Command::RemoveGroupMember {
                group,
                member: *OTHER,
            },
            Command::SetGroupAdmin {
                group,
                member: me,
                admin: true,
            },
            Command::SetGroupLink { group, on: true },
            Command::SetGroupPicture {
                group,
                picture: None,
            },
            Command::AddChannel {
                group,
                name: "new".into(),
            },
            Command::RemoveChannel {
                group,
                name: "general".into(),
            },
            Command::RenameGroup {
                group,
                name: "new".into(),
            },
        ] {
            b.e.command(command);
            assert!(failed(&b.told()));
            assert_eq!(*b.state(), before);
        }
        b.join_group(true);
        b.e.command(Command::RemoveGroupMember { group, member: me });
        assert!(failed(&b.told()), "an admin leaves, and is not removed");
        assert!(b.state().members.contains(&me));
        b.e.command(Command::SetGroupAdmin {
            group,
            member: PEER,
            admin: true,
        });
        let admins: Vec<_> = b.state().active().copied().collect();
        assert_eq!((admins, b.our_changes()), (vec![me, PEER], 2));
        assert_eq!(b.e.group_view(&group).unwrap().admins, [me, PEER]);
    }

    #[tokio::test]
    async fn a_removed_member_is_told_and_the_secret_changes() {
        let mut b = Bench::new("removed");
        let group = b.join_group(true);
        let secret = b.state().secret;
        b.e.command(Command::RemoveGroupMember {
            group,
            member: PEER,
        });
        assert_eq!(b.our_changes(), 2);
        assert_ne!(b.state().secret, secret);
        for (peer, kept) in [(PEER, false), (*OTHER, true)] {
            let told = b.waiting(peer);
            let [DirectContent::GroupState(state)] = &told[..] else {
                panic!("{told:?}");
            };
            assert_eq!(state.members.contains(&peer), kept);
            assert_eq!(state.secret == b.state().secret, kept);
        }
    }

    #[tokio::test]
    async fn who_leaves_our_group_does_not_get_its_new_secret() {
        let mut b = Bench::new("left");
        for ours in [false, true] {
            let group = b.join_group(ours);
            let before = b.state().clone();
            let leaver = *OTHER;
            b.e.direct(random(), 0, DirectContent::GroupLeave { group });
            assert_eq!(*b.state(), before, "not a member");
            b.e.direct(leaver, 0, DirectContent::GroupLeave { group });
            assert!(!b.state().members.contains(&leaver));
            let before_us = before.changes_of(&b.e.me());
            assert_eq!(b.our_changes(), before_us + u64::from(ours));
            assert_eq!(b.state().secret != before.secret, ours);
            assert_eq!(b.waiting(PEER).len(), usize::from(ours));
            assert!(b.waiting(leaver).is_empty());
        }
    }

    #[tokio::test]
    async fn a_group_has_at_most_fifty_channels_each_once() {
        let mut b = Bench::new("channels");
        let group = b.join_group(true);
        let add = |b: &mut Bench, name: &str| {
            let name = name.into();
            b.e.command(Command::AddChannel { group, name });
            b.state().channels.len()
        };
        assert_eq!(add(&mut b, "New Room"), 2);
        assert_eq!(b.state().channels[1], "new-room");
        assert_eq!(b.our_changes(), 2);
        assert_eq!(add(&mut b, "new room"), 2);
        assert_eq!(add(&mut b, " "), 2);
        for n in 3..=50 {
            assert_eq!(add(&mut b, &n.to_string()), n);
        }
        assert_eq!(add(&mut b, "one more"), 50);
    }

    #[tokio::test]
    async fn changing_nothing_in_a_group_is_told_to_nobody() {
        let mut b = Bench::new("nothing");
        let group = b.join_group(true);
        let (before, me) = (b.state().clone(), b.e.me());
        let name = |s: &str| s.to_string();
        for command in [
            Command::RenameGroup {
                group,
                name: name(" "),
            },
            Command::RenameGroup {
                group,
                name: before.name.clone(),
            },
            Command::AddGroupMembers {
                group,
                members: vec![PEER, me],
            },
            Command::SetGroupAdmin {
                group,
                member: me,
                admin: false,
            },
            Command::SetGroupAdmin {
                group,
                member: random(),
                admin: true,
            },
            Command::RemoveChannel {
                group,
                name: name("general"),
            },
        ] {
            b.e.command(command);
            assert_eq!(*b.state(), before);
        }
        assert!(b.waiting(PEER).is_empty());
        let name = name("Crew");
        b.e.command(Command::RenameGroup { group, name });
        assert_eq!((&b.state().name[..], b.our_changes()), ("Crew", 2));
        assert_eq!(b.waiting(PEER).len(), 1);
    }

    #[tokio::test]
    async fn a_channel_goes_with_its_messages() {
        for ours in [true, false] {
            let mut b = Bench::new("channel-gone");
            let group = b.join_group(ours);
            let conv = ConvId::Group(group);
            let mut state = b.state().clone();
            state.channels.push("side".into());
            b.e.st.groups.get_mut(&group).unwrap().state = state.clone();
            for channel in ["general", "side"] {
                b.e.command(Command::SendText {
                    conv,
                    channel: Some(channel.into()),
                    body: channel.into(),
                    reply: None,
                });
            }
            let name = || "side".to_string();
            for gone in ["none", "side"] {
                if ours {
                    let name = gone.into();
                    b.e.command(Command::RemoveChannel { group, name });
                } else {
                    state.admins[0].changes += 1;
                    state.channels.retain(|c| c != gone);
                    b.e.direct(PEER, 0, DirectContent::GroupState(state.clone()));
                }
                let left = b.e.st.history[&conv].iter().map(|m| m.body.clone());
                let mut there = vec!["general".to_string()];
                there.extend((gone == "none").then(name));
                assert_eq!(left.collect::<Vec<_>>(), there);
                assert_eq!(b.state().channels, there);
            }
        }
    }

    #[tokio::test]
    async fn a_group_left_is_forgotten_and_the_others_kept() {
        let mut b = Bench::new("forget");
        let group = b.join_group(false);
        let mut key = OwnSenderKey::generate();
        for g in [group, [2; 16]] {
            b.e.group_message(key.encrypt(g, PEER, &[]), 0);
        }
        b.e.command(Command::StartCall(PEER));
        b.waiting(PEER);
        b.e.command(Command::LeaveGroup(group));
        assert!(b.e.call.is_some(), "a call of its own");
        let told = b.waiting(PEER);
        assert!(matches!(told[..], [DirectContent::GroupLeave { group: g }] if g == group));
        let left: Vec<_> = b.e.st.pending_group.iter().map(|p| p.msg.group).collect();
        assert_eq!(left, [[2; 16]]);
        assert!(b.e.st.groups.is_empty());

        b.join_group(false);
        b.e.command(Command::JoinVoice(group));
        b.e.command(Command::LeaveGroup(group));
        assert!(b.e.call.is_none(), "its voice channel");
    }

    #[tokio::test]
    async fn messages_that_cannot_be_read_yet_are_kept_up_to_a_limit() {
        let mut b = Bench::new("early");
        let mut key = OwnSenderKey::generate();
        for ts in 0..=PENDING_GROUP_MAX as u64 {
            b.e.group_message(key.encrypt([1; 16], PEER, &[]), ts);
        }
        assert_eq!(b.e.st.pending_group.len(), PENDING_GROUP_MAX);
        assert_eq!(b.e.st.pending_group[0].ts, 1, "the oldest goes");
    }

    #[tokio::test]
    async fn a_voice_channel_is_joined_once_and_left_aloud() {
        let mut b = Bench::new("channel");
        let me = b.e.me();
        let g = b.join_group(false);
        let presence = |b: &mut Bench| -> Vec<bool> {
            b.waiting(PEER)
                .iter()
                .filter_map(|c| match c {
                    DirectContent::VoicePresence { joined, .. } => Some(*joined),
                    _ => None,
                })
                .collect()
        };
        b.e.command(Command::JoinVoice(g));
        assert_eq!(b.e.call.as_ref().unwrap().allowed, [PEER, *OTHER].into());
        assert!(b.e.voice[&g].contains(&me));
        assert_eq!(presence(&mut b), [true]);
        b.e.command(Command::JoinVoice(g));
        assert_eq!(presence(&mut b), [false; 0], "already there");
        b.in_room(&[PEER]);
        b.in_room(&[]);
        assert!(b.e.call.is_some(), "alone, but still there");
        b.waiting(PEER);
        b.e.command(Command::LeaveCall);
        assert_eq!(presence(&mut b), [false]);
        assert!(!b.e.voice[&g].contains(&me));
        b.e.st.groups.get_mut(&g).unwrap().state.secret = random();
        b.e.command(Command::StartCall(PEER));
        b.e.command(Command::JoinVoice(g));
        assert_eq!(b.e.call.as_ref().unwrap().conv, ConvId::Group(g));
    }

    #[tokio::test]
    async fn who_comes_or_goes_in_a_call_changes_our_media_key() {
        let mut b = Bench::new("media-keys");
        let me = b.e.me();
        b.e.command(Command::StartCall(PEER));
        b.waiting(PEER);
        let keys = |b: &mut Bench| -> Vec<u32> {
            b.waiting(PEER)
                .iter()
                .filter_map(|c| match c {
                    DirectContent::CallKey { epoch, .. } => Some(*epoch),
                    _ => None,
                })
                .collect()
        };
        let names = b.names(&[PEER]);
        b.e.room_peers([0; 16], names);
        let room = b.e.call.as_ref().unwrap().room;
        b.e.room_peers(room, vec![PEER]);
        b.in_room(&[me, *OTHER]);
        assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Outgoing);
        assert!(b.waiting(*OTHER).is_empty(), "added by the relay");
        b.in_room(&[me, PEER]);
        assert_eq!(keys(&mut b), [2]);
        assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Active);
        b.in_room(&[PEER, PEER]);
        assert_eq!(keys(&mut b), [0; 0], "nobody new");
        b.told();
        b.in_room(&[]);
        assert!(noticed(&b.told(), "Call ended."));
        assert!(b.e.call.is_none());
        assert!(b.waiting(PEER).is_empty(), "nothing to cancel");
    }

    #[tokio::test]
    async fn each_participant_gets_a_proof_of_its_own() {
        let mut b = Bench::new("proofs");
        let g = b.join_group(true);
        b.e.command(Command::JoinVoice(g));
        for id in [PEER, *OTHER] {
            b.waiting(id);
        }
        let keys = |b: &mut Bench, ids: &[IdentityKey]| -> Vec<_> {
            b.in_room(ids);
            let sent = ids.iter().flat_map(|id| b.waiting(*id));
            sent.filter_map(|c| match c {
                DirectContent::CallKey { key, .. } => Some(key),
                _ => None,
            })
            .collect()
        };
        let alone = keys(&mut b, &[PEER]);
        assert!(alone[0].proof.is_none(), "a single other");
        let both = keys(&mut b, &[PEER, *OTHER]);
        assert_eq!(both[0].secret, both[1].secret);
        assert_ne!(both[0].secret, alone[0].secret);
        let [a, c] = [0, 1].map(|i| both[i].proof.clone().unwrap());
        assert_eq!((a.of, c.of, a.place + c.place), (2, 2, 1));
        assert_ne!(a.key, c.key);
    }

    #[tokio::test]
    async fn a_call_holds_no_more_than_a_room() {
        let mut b = Bench::new("crowd");
        b.e.command(Command::StartCall(PEER));
        let crowd: Vec<IdentityKey> = (0..=MAX_PROOFS).map(|_| random()).collect();
        b.e.call.as_mut().unwrap().allowed = crowd.iter().copied().collect();
        b.in_room(&crowd);
        let c = b.e.call.as_ref().unwrap();
        assert_eq!(c.in_room.len(), MAX_PROOFS);
    }

    #[tokio::test]
    async fn a_call_stays_in_its_room_across_connections() {
        let mut b = Bench::new("rejoin");
        let me = b.e.me();
        b.e.anon_event(connected());
        assert!(b.sent().await.is_empty(), "no call");
        b.e.command(Command::StartCall(PEER));
        let c = b.e.call.as_ref().unwrap();
        let (id, room, seat) = (c.id, c.room, c.seat);
        for _ in 0..2 {
            let joined: Vec<_> = b.sent().await;
            let joined = joined.iter().find_map(|m| match m {
                ClientMsg::JoinRoom { room, member, seat } => Some((*room, *member, *seat)),
                _ => None,
            });
            let (r, member, s) = joined.expect("not joined");
            assert_eq!((r, s), (room, seat));
            assert!(calls::is_member(&id, &member, &me));
            assert_ne!(room[..], id[..16], "the relay must not learn the id");
            b.e.anon_event(offline());
            b.e.anon_event(connected());
        }
        while b.out.try_recv().is_ok_and(|m| {
            let of_a_call = matches!(m, ClientMsg::JoinRoom { .. } | ClientMsg::LeaveRoom);
            assert!(!of_a_call, "signed in");
            true
        }) {}
    }

    #[tokio::test]
    async fn each_group_has_its_calls_which_change_with_its_secret() {
        let g = group(&Bench::new("group-call"));
        let call = group_call(&g);
        assert_eq!(call, group_call(&g.clone()));
        let (id, secret) = (random(), random());
        assert_ne!(call, group_call(&GroupState { id, ..g.clone() }));
        assert_ne!(call, group_call(&GroupState { secret, ..g }));
    }

    #[tokio::test]
    async fn push_to_talk_opens_the_microphone_while_the_key_is_held() {
        let mut b = Bench::new("talk");
        let muted = |b: &Bench| b.e.media.muted.load(Ordering::Relaxed);
        let mut key = PushToTalk {
            on: true,
            ..PushToTalk::default()
        };
        b.e.command(Command::SetPushToTalk(key.clone()));
        assert_eq!(b.e.snapshot().push_to_talk, key);
        assert!(!muted(&b), "a voice message is still recorded");
        b.e.command(Command::StartCall(PEER));
        assert!(muted(&b));
        b.e.command(Command::Talk(false));
        assert!(muted(&b), "it was not held");
        b.e.command(Command::Talk(true));
        assert!(!muted(&b));
        b.e.command(Command::SetMuted(true));
        assert!(muted(&b), "muted all the same");
        b.e.command(Command::SetMuted(false));
        b.e.command(Command::Talk(false));
        assert!(matches!(b.e.talk, Talk::Released(_)));
        b.e.talk_ends();
        assert!(!muted(&b), "the end of the word");
        b.e.talk = Talk::Released(Instant::now().checked_sub(TALK_TAIL).unwrap());
        b.e.talk_ends();
        assert!(muted(&b));
        key.on = false;
        b.e.command(Command::SetPushToTalk(key));
        assert!(!muted(&b));
        b.e.command(Command::SetMuted(true));
        b.e.command(Command::LeaveCall);
        assert!(!muted(&b));
    }

    #[tokio::test]
    async fn a_call_given_up_stops_ringing_there() {
        let mut b = Bench::new("give-up");
        b.e.command(Command::StartCall(PEER));
        b.e.command(Command::LeaveCall);
        let sent = b.waiting(PEER);
        use DirectContent::{CallCancel, CallInvite};
        assert!(matches!(
            sent[..],
            [CallInvite { call: a }, CallCancel { call: b }] if a == b
        ));
    }

    #[tokio::test]
    async fn a_media_key_counts_only_from_who_we_call() {
        let mut b = Bench::new("call-key");
        b.e.command(Command::StartCall(PEER));
        let call = b.e.call.as_ref().unwrap().id;
        b.told();
        let key = |call, epoch| DirectContent::CallKey {
            call,
            epoch,
            key: OwnKey::new(1).given_to(0),
        };
        b.e.direct(*OTHER, 0, key(call, 1));
        b.e.direct(PEER, 0, key([0; 32], 1));
        assert!(b.told().is_empty());
        b.e.direct(PEER, 0, key(call, 1));
        let told = b.told();
        assert!(matches!(
            &told[..],
            [Event::Call(Some(c))]
                if c.phase == CallPhase::Active && c.participants == [PEER]
        ));
        b.e.direct(PEER, 0, key(call, 2));
        assert!(b.told().is_empty(), "they are shown already");
    }

    #[tokio::test]
    async fn a_strangers_requests_wait_for_an_answer() {
        let mut b = Bench::new("requests");
        let state = group(&b);
        let g = state.id;
        b.e.direct(PEER, 0, DirectContent::GroupState(state.clone()));
        assert!(!b.e.st.groups[&g].accepted);
        assert!(b.e.st.contacts.is_empty(), "one request, not two");
        b.receive_text(PEER);
        assert!(!b.contact(PEER).accepted);
        assert_eq!(b.e.st.requests(), 2);

        b.e.command(Command::Accept(ConvId::Group(g)));
        b.e.command(Command::Accept(ConvId::Direct(PEER)));
        b.e.command(Command::Accept(ConvId::Direct(*OTHER)));
        assert!(b.e.st.groups[&g].accepted && b.contact(PEER).accepted);
        assert_eq!(b.e.st.requests(), 0);
        assert!(!b.e.st.contacts.contains_key(&*OTHER), "who never asked");

        // a contact's invitation needs no answer
        let id = [9; 16];
        b.e.direct(
            PEER,
            0,
            DirectContent::GroupState(GroupState { id, ..state }),
        );
        assert!(b.e.st.groups[&id].accepted);
    }

    #[tokio::test]
    async fn requests_are_kept_up_to_a_limit() {
        let mut b = Bench::new("flood");
        let g = b.join_group(false);
        b.e.ensure_contact(PEER, true);
        for _ in 0..=REQUESTS_MAX {
            b.receive_text(random());
        }
        assert_eq!(b.e.st.requests(), REQUESTS_MAX);
        let invitation = |b: &Bench, admin| {
            let members = vec![admin, b.e.me()];
            DirectContent::GroupState(GroupState::new("team".into(), admin, members))
        };
        let c = invitation(&b, *OTHER);
        b.e.direct(*OTHER, 0, c);
        assert_eq!(b.e.st.requests(), REQUESTS_MAX, "nor an invitation");

        // those already there still get through
        let c = invitation(&b, PEER);
        b.e.direct(PEER, 0, c);
        b.receive_text(PEER);
        assert_eq!((b.e.st.groups.len(), b.contact(PEER).unread), (2, 1));
        let asking = *b.e.st.contacts.iter().find(|(_, c)| !c.accepted).unwrap().0;
        b.receive_text(asking);
        assert_eq!(b.contact(asking).unread, 2);
        let joined = DirectContent::VoicePresence {
            group: g,
            joined: true,
        };
        b.e.direct(*OTHER, 0, joined);
        assert!(
            b.e.voice[&g].contains(&*OTHER),
            "a member who is no contact"
        );
    }

    #[tokio::test]
    async fn nothing_more_is_heard_from_who_is_blocked() {
        let mut b = Bench::new("blocked");
        let g = b.join_group(false);
        b.e.ensure_contact(PEER, true);
        b.receive_text(PEER);
        let ring = |call| DirectContent::CallInvite { call };
        b.e.direct(PEER, now_millis(), ring([1; 32]));
        let invitation = GroupState {
            id: [9; 16],
            ..group(&b)
        };
        b.e.st
            .groups
            .insert([9; 16], Group::new(invitation.clone(), PEER, false));

        b.e.command(Command::Block(b.e.me()));
        assert!(b.e.st.blocked.is_empty(), "not ourselves");
        b.e.command(Command::Block(PEER));
        assert!(b.e.st.contacts.is_empty() && b.e.st.history.is_empty());
        assert!(b.e.ringing.is_empty());
        let groups: Vec<_> = b.e.st.groups.keys().copied().collect();
        assert_eq!(groups, [g], "their invitation goes, the shared group stays");

        b.receive_text(PEER);
        b.e.direct(PEER, now_millis(), ring([2; 32]));
        b.e.direct(PEER, 0, DirectContent::GroupState(invitation));
        assert!(b.e.st.contacts.is_empty() && b.e.ringing.is_empty());
        assert_eq!(b.e.st.groups.len(), 1);

        // the group they manage goes on, without what they say in it
        let mut state = b.state().clone();
        state.admins[0].changes += 1;
        state.name = "Renamed".into();
        b.e.direct(PEER, 0, DirectContent::GroupState(state));
        assert_eq!(b.state().name, "Renamed");
        let mut key = OwnSenderKey::generate();
        b.knows(PEER);
        b.e.sender_key(PEER, &key.distribution(g));
        let mut say = |b: &mut Bench| {
            let text = GroupContent::Message {
                channel: String::new(),
                message: Message::text(random(), 0, "hello".into()),
            };
            let m = key.encrypt(g, PEER, &encode(&text).unwrap());
            b.e.group_message(m, 0);
            b.e.st.history.get(&ConvId::Group(g)).map_or(0, |h| h.len())
        };
        assert_eq!(say(&mut b), 0);

        b.e.command(Command::Unblock(PEER));
        assert_eq!(say(&mut b), 1, "heard again");
        b.receive_text(PEER);
        assert!(!b.contact(PEER).accepted, "but a stranger");
    }

    #[tokio::test]
    async fn who_is_blocked_hangs_up_and_adding_them_unblocks_them() {
        let mut b = Bench::new("unblocked");
        let name = "Ann".into();
        b.e.command(Command::AddContact { id: PEER, name });
        b.e.command(Command::StartCall(PEER));
        b.e.command(Command::Block(*OTHER));
        assert!(b.e.call.is_some(), "a call with someone else");
        b.told();
        b.e.command(Command::Block(PEER));
        assert!(b.e.call.is_none());
        let told = b.told();
        assert!(
            told.iter()
                .any(|e| matches!(e, Event::Blocked(ids) if ids.len() == 2))
        );
        let names = [(PEER, "Ann".into()), (*OTHER, short(&OTHER))];
        assert_eq!(b.e.st.blocked, names.into());
        let name = String::new();
        b.e.command(Command::AddContact { id: PEER, name });
        assert!(b.contact(PEER).accepted);
        assert_eq!(b.e.blocked(), [(*OTHER, short(&OTHER))]);
    }

    #[tokio::test]
    async fn only_a_contact_rings_and_only_they_stop_it() {
        let mut b = Bench::new("ring");
        let call = [1; 32];
        let invite = || DirectContent::CallInvite { call };
        let now = now_millis();
        b.e.direct(PEER, now, invite());
        b.receive_text(PEER);
        b.e.direct(PEER, now, invite());
        assert!(b.e.ringing.is_empty(), "a stranger");
        b.e.ensure_contact(PEER, true);
        let stale = now - RING_TIMEOUT.as_millis() as u64 - 1;
        b.e.direct(PEER, stale, invite());
        assert!(b.e.ringing.is_empty(), "too late");
        b.e.direct(PEER, now, invite());
        assert!(b.e.ringing.contains_key(&call));
        b.e.direct(*OTHER, now, DirectContent::CallCancel { call });
        assert!(b.e.ringing.contains_key(&call));
        b.e.direct(PEER, now, DirectContent::CallCancel { call });
        assert!(b.e.ringing.is_empty());
        b.e.direct(PEER, now, invite());
        b.e.command(Command::DeclineCall(call));
        let sent = b.waiting(PEER);
        assert!(matches!(sent[..], [DirectContent::CallDecline { call: c }] if c == call));
        b.e.direct(PEER, now, invite());
        b.e.command(Command::AcceptCall(call));
        assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Active);
    }

    #[tokio::test]
    async fn only_who_we_call_declines_that_call() {
        let mut b = Bench::new("decline");
        b.e.command(Command::StartCall(PEER));
        let call = b.e.call.as_ref().unwrap().id;
        b.e.direct(*OTHER, 0, DirectContent::CallDecline { call });
        b.e.direct(PEER, 0, DirectContent::CallDecline { call: [0; 32] });
        assert!(b.e.call.is_some());
        b.told();
        b.e.direct(PEER, 0, DirectContent::CallDecline { call });
        assert!(noticed(&b.told(), "Call declined."));
        assert!(b.e.call.is_none());
    }

    #[tokio::test]
    async fn settings_are_saved_when_they_change() {
        let mut b = Bench::new("settings");
        let voice = VoiceSettings {
            auto_gain: false,
            ..b.e.st.voice
        };
        let devices = DeviceChoice {
            input: Some(AudioDevice {
                id: "mic".into(),
                name: "mic".into(),
            }),
            output: None,
            camera: None,
        };
        for changed in [true, false] {
            for command in [
                Command::SetVoiceSettings(voice),
                Command::SetAudioDevices(devices.clone()),
            ] {
                b.changed();
                b.e.command(command);
                assert_eq!(b.changed(), changed);
            }
        }
        assert_eq!((b.e.st.voice, &b.e.st.devices), (voice, &devices));
    }
    #[tokio::test]
    async fn who_sends_files_gets_tokens_ahead_once_per_connection() {
        let mut b = Bench::new("tokens");
        // how often the relay was asked for its key, which it gives, but
        // no tokens
        async fn asked(b: &mut Bench) -> usize {
            b.e.maintenance(now_millis());
            let mut asked = 0;
            for m in b.sent().await {
                if let ClientMsg::GetTokenKey { req } = m {
                    asked += 1;
                    let key = [1; 32];
                    b.e.anon.answer(req, ServerMsg::TokenKey { req, key });
                }
            }
            tokio::task::yield_now().await;
            while let Ok(m) = b.out.try_recv() {
                if let ClientMsg::GetTokens { req, .. } = m {
                    let code = ErrorCode::QuotaExceeded;
                    b.e.net.answer(req, ServerMsg::Error { req, code });
                }
            }
            tokio::task::yield_now().await;
            asked
        }
        b.e.connected = true;
        b.e.anon_event(connected());
        assert_eq!(asked(&mut b).await, 0, "no file was ever sent");
        let wallet = b.e.wallet.clone();
        let first = tokio::spawn(async move { wallet.take(1).await });
        assert_eq!(asked(&mut b).await, 1, "for that file");
        assert_eq!(first.await.unwrap(), Err(crate::wallet::Short::Today));
        for _ in 0..2 {
            assert_eq!(asked(&mut b).await, 1);
            assert_eq!(asked(&mut b).await, 0, "once");
            b.e.anon_event(offline());
            assert_eq!(asked(&mut b).await, 0);
            b.e.anon_event(connected());
        }
        b.e.connected = false;
        assert_eq!(asked(&mut b).await, 0, "it could not grant them");
    }

    #[tokio::test]
    async fn a_rate_cap_holds_for_the_call_it_names() {
        let mut b = Bench::new("cap");
        b.e.command(Command::StartCall(PEER));
        let ours = b.e.call.as_ref().unwrap().room;
        for (room, cap) in [([0; 16], None), (ours, Some(20_000))] {
            b.e.server_msg(ServerMsg::RateCap {
                room,
                bps: 20_000,
                video_bps: 0,
                loss_pct: 0,
            });
            assert_eq!(b.e.media.rate_cap(), cap);
        }
    }
    #[cfg(all(feature = "audio", native_video))]
    #[tokio::test]
    async fn another_device_is_used_at_once_and_only_then() {
        let mut b = Bench::new("devices-of-a-call");
        b.e.command(Command::StartCall(PEER));
        b.e.command(Command::ShowCamera(true));
        assert!(b.e.video.on(Source::Camera));
        let device = |id: &str| {
            Some(crate::api::AudioDevice {
                id: id.into(),
                name: id.into(),
            })
        };
        // whether the sound, and the camera, started again
        let choose = |b: &mut Bench, d: &DeviceChoice| {
            let runs = b.e.video.runs();
            b.told();
            b.e.command(Command::SetAudioDevices(d.clone()));
            let sound = b.told().iter().any(|e| matches!(e, Event::Call(_)));
            (sound, b.e.video.runs() > runs)
        };
        let mut d = DeviceChoice::default();
        assert_eq!(choose(&mut b, &d), (false, false), "the same");
        d.camera = device("second camera");
        assert_eq!(choose(&mut b, &d), (false, true));
        d.input = device("headset");
        assert_eq!(choose(&mut b, &d), (true, false));
        b.e.command(Command::ShowCamera(false));
        d.camera = None;
        assert_eq!(choose(&mut b, &d), (false, false), "it is off");
    }

    #[tokio::test]
    async fn a_file_sent_again_does_not_replace_the_first() {
        let mut b = Bench::new("same-file");
        let id = random();
        for (from, blob) in [(PEER, [1; 16]), (PEER, [2; 16]), (*OTHER, [3; 16])] {
            let file = FileRef {
                blob,
                key: random(),
                size: 1,
                name: "notes.txt".into(),
                mime: "text/plain".into(),
                dims: None,
                duration_ms: None,
            };
            let m = Message {
                file: Some(file),
                ..Message::text(id, 0, String::new())
            };
            b.e.direct(from, 0, DirectContent::Message(m));
            assert_eq!(b.e.st.files[&id].blob, [1; 16]);
        }
    }
}
