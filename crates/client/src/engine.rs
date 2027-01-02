//! The client core: a single-threaded actor owning all state. Every input
//! (UI command, server message, timer) is processed sequentially, which makes
//! ratchet updates trivially race-free. Nothing here ever blocks the UI.

use crate::antivirus::{self, Scan, Scanner};
use crate::api::*;
use crate::audio::AudioEngine;
use crate::clean::clean;
use crate::content::*;
use crate::group::{Group, GroupEdit, Person, Wish};
use crate::media::MediaShared;
use crate::net::{Net, NetEvent};
use crate::picture::is_picture;
use crate::rights::*;
use crate::rt::{self, Instant};
use crate::store::*;
use crate::text::{Text, text};
use crate::transfer::{self, MemoryCache, OutFile};
use crate::video::{self, Pictures, What};
use crate::wallet::Wallet;
use clos_crypto::Identity;
use clos_crypto::devices::{Devices, open_record, record_slot};
use clos_crypto::identity::id_of;
use clos_crypto::link::LinkCode;
use clos_crypto::prims::{random, sha256};
use clos_crypto::seal::SharedSeal;
use clos_crypto::sender_key::{GroupId, OwnSenderKey, SenderKeyDistribution, Tagged};
use clos_crypto::{CryptoError, identity_to_string};
use clos_proto::lists::Lists;
use clos_proto::*;
use clos_video::Source;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;

#[cfg(any(test, fuzzing))]
pub mod bench;

mod absence;
mod alerts;
mod backup;
mod bots;
mod call;
mod calllog;
mod crowd;
mod devices;
mod door;
mod files;
mod groups;
mod guard;
mod lifetime;
mod limits;
mod linking;
mod messages;
mod moderation;
mod notes;
mod notices;
mod parts;
mod past;
mod people;
mod privacy;
mod progress;
mod reading;
mod receive;
mod relay;
mod send;
mod sounds;
mod status;
mod sync;
mod typing;
mod views;
mod waking;
mod watch;
mod wishes;
use absence::Absent;
use alerts::{Burst, Told};
use call::{Call, Talk};
use devices::Rekeys;
use door::Door;
use files::{Saving, Sending, Upload};
use guard::Floods;
use limits::Warned;
use linking::{Joining, Linking};
use notes::Notes;
use notices::{About, Notices};
use progress::{Rounds, Turn};
use reading::{RECEIPTS_WAIT, Receipts};
use sounds::Sound;
use status::Statuses;
use typing::Typing;

/// How often what changed is saved, unless something waits to be sent.
const SAVE_EVERY: Duration = Duration::from_millis(150);
/// How long after a save that failed, as when the disk is full.
const SAVE_AGAIN: Duration = Duration::from_secs(5);
/// The relay takes no more in one frame.
const ACKS_AT_ONCE: usize = 10_000;
/// How long the end waits for a save.
const LAST_SAVE: Duration = Duration::from_secs(if cfg!(target_arch = "wasm32") { 3 } else { 60 });
const RING_TIMEOUT: Duration = Duration::from_secs(45);
const EPHEMERAL_TTL_MS: u64 = 60_000;
/// How long we count on the relay to keep the handshake of a session, which
/// is several kB: the messages after it cannot be read without.
const HANDSHAKE_AGAIN_MS: u64 = 3600 * 1000;

pub enum Internal {
    /// The prekeys of a device.
    Bundle(IdentityKey, Option<Box<PrekeyBundle>>),
    /// Something arrived at the address of our link code.
    Asked { id: u64, payload: bytes::Bytes },
    /// What the link of a message of ours leads to.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Previewed {
        conv: ConvId,
        id: MsgId,
        preview: Preview,
    },
    /// The copy for a new device is on the relay, or not.
    CopyGiven {
        /// The device, which reads at `to` until it has the copy.
        key: IdentityKey,
        to: IdentityKey,
        code: LinkCode,
        /// What the two devices share.
        seal: Arc<clos_crypto::link::CopyKey>,
        result: Result<FileRef, Text>,
    },
    /// The copy of our main device's profile, on a new one.
    CopyTaken(Result<Vec<u8>, Text>),
    /// The people of a private relay that we run.
    Members(Option<Vec<MemberInfo>>),
    /// It did not take our answer to one of them.
    NotDecided,
    /// The record of a person.
    Devices(IdentityKey, Option<Vec<u8>>),
    /// The relay has this version of the list of our devices.
    DevicesKept(u64),
    /// The relay does not have our devices: tell it again.
    DevicesNotKept,
    /// The save under way ended.
    Saved(Result<(), String>),
    /// Audio failed after the call started (browser: permission, devices,
    /// codec load), or only partly works (no microphone).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    AudioError(String),
    /// A sound device of the call was unplugged, or the chosen one is back:
    /// reopen them (desktop).
    #[cfg_attr(not(sound_devices), allow(dead_code))]
    AudioDevicesChanged,
    /// For how long nobody used this computer, if its system can say.
    Unused(Option<Duration>),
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
    /// A file to send was opened, or could not be.
    Opened {
        to: Sending,
        file: Result<OutFile, Text>,
    },
    /// The same, for one that a restart stopped.
    Reopened {
        id: MsgId,
        file: Result<OutFile, Text>,
    },
    /// The relay has the next part of a file.
    PartSent { id: MsgId, part: Part },
    /// An upload ended.
    Uploaded {
        id: MsgId,
        result: Result<Vec<Part>, Text>,
    },
    /// A file was saved where the user wanted it.
    FileSaved {
        conv: ConvId,
        id: MsgId,
        /// What the antivirus said, if it was asked.
        result: Result<Option<Scan>, Text>,
    },
    /// A file was read from the cache or downloaded.
    Fetched {
        conv: ConvId,
        id: MsgId,
        blob: BlobId,
        result: Result<Vec<u8>, Text>,
        from_disk: bool,
    },
}

/// What must not leave before the state it comes from is saved. A crash would
/// otherwise bring back a state from before: it would encrypt other messages
/// with the keys of those already sent, which their recipients then take for
/// copies, or miss the secrets of prekeys that others use.
#[derive(Default)]
struct Held {
    /// Messages from the relay that the state holds.
    acks: Vec<u64>,
    /// Prekeys, for the signed-in session.
    prekeys: Vec<ClientMsg>,
    /// Requests of the outbox.
    outbox: HashSet<u32>,
}

impl Held {
    fn is_empty(&self) -> bool {
        self.acks.is_empty() && !self.to_send()
    }

    /// Whether there is more than acknowledgements, which nobody waits for.
    fn to_send(&self) -> bool {
        !self.prekeys.is_empty() || !self.outbox.is_empty()
    }

    /// Hold `earlier` too.
    fn put_back(&mut self, earlier: Self) {
        self.acks.splice(0..0, earlier.acks);
        self.prekeys.splice(0..0, earlier.prekeys);
        self.outbox.extend(earlier.outbox);
    }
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
    /// While the user chooses a screen to show.
    choosing_screen: Option<video::Watch>,
    dirty: bool,
    /// What to send once the present state is saved.
    held: Held,
    /// What to send once the save under way ends.
    saving: Option<Held>,
    /// When the last save started, and how long it took.
    saved_at: Instant,
    save_took: Duration,
    /// The last save failed: the next one is then.
    save_again: Option<Instant>,
    /// Whom to name to the large groups we run.
    newcomers: HashMap<GroupId, crowd::Newcomers>,
    /// Members of groups who are being written to one by one.
    rounds: Rounds,
    /// The relay had enough for now: nothing is sent until then.
    send_again: Option<Instant>,
    inflight: HashSet<IdentityKey>,
    call: Option<Call>,
    ringing: HashMap<CallId, (IdentityKey, Instant)>,
    acts: parts::Acts,
    wishes: wishes::Wishes,
    statuses: Statuses,
    connected: bool,
    door: Door,
    /// As last told.
    conn: ConnState,
    /// Whether a window shows what we tell.
    watched: bool,
    /// How high it shows the videos of each one in a call.
    sizes: BTreeMap<IdentityKey, u16>,
    /// Where the app wants this device to be woken, once it said so.
    wake_at: Option<Option<Box<clos_proto::WakeAddress>>>,
    /// Where the relay wakes it.
    woken_at: Option<Box<clos_proto::WakeAddress>>,
    /// For how many seconds the relay keeps messages, once it said so.
    relay_keeps: Option<u64>,
    relay_keeps_files: Option<u64>,
    /// How it does, as it said last.
    relay_health: Health,
    anon_connected: bool,
    /// The live session goes over TCP (UDP blocked).
    over_tcp: bool,
    uploads: HashMap<MsgId, Upload>,
    opening: files::Opening,
    saves: HashMap<MsgId, Saving>,
    /// What looks at files before they are saved.
    scanner: Scanner,
    /// The largest file that the relay takes, once it told us.
    max_file: u64,
    wallet: Wallet,
    /// The wallet was filled for this anonymous session.
    stocked: bool,
    downloads: HashMap<MsgId, rt::Scoped>,
    files: MemoryCache,
    files_dir: Option<std::path::PathBuf>,
    notes: Notes,
    /// Alerts given lately, by conversation; those of strangers share one.
    told: HashMap<Option<ConvId>, Told>,
    burst: Burst,
    /// When we last told of someone in the voice room of a group.
    voice_told: HashMap<GroupId, Instant>,
    warned: Warned,
    /// A code of ours that adds a device.
    linking: Option<Linking>,
    /// A code typed here, to be a device of someone.
    joining: Option<Joining>,
    /// The codes that showed their digits here, and when: each serves once.
    compared_codes: Vec<(LinkCode, Instant)>,
    /// This profile is now that of a device of someone: start again.
    joined: bool,
    /// Our devices may have changed without a word: ask the relay.
    check_devices: bool,
    /// The relay knew nothing of us: it asks a token for our list.
    devices_cost: bool,
    /// The recipients that the relay keeps for the anonymous connection, as it
    /// does ([`Lists`]). `None` once it turned out to have others: they are
    /// named with each message until the next connection.
    lists: Option<Lists>,
    /// The messages that went without their recipients, and have no answer yet.
    unnamed: HashSet<u32>,
    /// The relay did not take our devices.
    publish_again: bool,
    /// We do what another of our devices did: nobody is told.
    mirroring: bool,
    talk: Talk,
    absence: Absent,
    floods: Floods,
    /// Whom we asked for a whole group, and when.
    asked: HashMap<(GroupId, IdentityKey), Instant>,
    /// What waited for a group is being read: again, if there is more.
    retrying: Option<bool>,
    /// Since when the relay may have kept messages for us, by our clock.
    backlog_from: u64,
    /// Who made us give groups a new secret lately.
    rekeys: Rekeys,
    receipts: Receipts,
    typing: Typing,
    notices: Notices,
    /// The user has to type the passphrase again: alerts tell nothing.
    locked: bool,
}

/// A person's name, as it is shown.
fn clean_name(s: &str) -> String {
    clean(s, MAX_PERSON_NAME, false)
}

fn short(id: &IdentityKey) -> String {
    identity_to_string(id).chars().take(8).collect()
}

/// What someone calls themselves: they could take the name of anyone.
fn doubted(name: &str) -> String {
    format!("{name}{DOUBT}")
}
const DOUBT: &str = " (?)";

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
            Arc::new(video::platform::Decoders(
                pictures.clone(),
                media.video.card.clone(),
            )),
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
        media.microphone.set(st.loudness.microphone);
        media.speakers.set(st.loudness.speakers);
        media.video.card.store(st.graphics_card, Ordering::Relaxed);
        #[cfg(all(native_audio, native_video))]
        media.video.set_sound(st.screen_sound);
        media.video.set_most(st.preferences.video.most());
        let files_dir = storage.files_dir();
        let mut st = st;
        // those of files that were only in memory do not survive a restart
        st.uploads.retain(|_, u| u.on_disk.is_some());
        for h in st.history.values_mut() {
            let lost = |m: &MessageView| {
                m.outgoing
                    && m.status == MessageStatus::Pending
                    && m.attachment.is_some()
                    && !st.files.contains_key(&m.id)
                    && !st.uploads.contains_key(&m.id)
            };
            // looked for first: what is borrowed to be changed is saved again
            let lost: Vec<usize> = (0..h.len()).filter(|&i| lost(&h[i])).collect();
            for m in lost {
                h.get_mut(m).expect("just seen").status = MessageStatus::Failed;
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
            choosing_screen: None,
            dirty: false,
            held: Held::default(),
            saving: None,
            saved_at: Instant::now(),
            save_took: Duration::ZERO,
            save_again: None,
            newcomers: HashMap::new(),
            rounds: Rounds::default(),
            send_again: None,
            inflight: HashSet::new(),
            call: None,
            ringing: HashMap::new(),
            acts: parts::Acts::default(),
            wishes: wishes::Wishes::default(),
            statuses: Statuses::default(),
            connected: false,
            conn: ConnState::Connecting { attempt: 0 },
            watched: true,
            sizes: BTreeMap::new(),
            wake_at: None,
            woken_at: None,
            relay_keeps: None,
            door: Door::default(),
            relay_keeps_files: None,
            relay_health: Health::default(),
            anon_connected: false,
            over_tcp: false,
            uploads: HashMap::new(),
            opening: files::Opening::default(),
            saves: HashMap::new(),
            scanner: antivirus::scan,
            max_file: MAX_FILE,
            wallet,
            stocked: false,
            downloads: HashMap::new(),
            files: MemoryCache::default(),
            files_dir,
            notes: Notes::default(),
            told: HashMap::new(),
            burst: Burst::default(),
            voice_told: HashMap::new(),
            warned: Warned::default(),
            linking: None,
            joining: None,
            compared_codes: Vec::new(),
            joined: false,
            check_devices: false,
            devices_cost: false,
            lists: Some(Lists::default()),
            unnamed: HashSet::new(),
            publish_again: false,
            mirroring: false,
            talk: Talk::default(),
            absence: Absent::new(),
            floods: Floods::default(),
            asked: HashMap::new(),
            retrying: None,
            backlog_from: 0,
            rekeys: Rekeys::default(),
            receipts: Receipts::default(),
            typing: Typing::default(),
            notices: Notices::default(),
            locked: false,
        }
    }

    fn me(&self) -> IdentityKey {
        self.st.me
    }

    fn emit(&self, e: Event) {
        let _ = self.events.try_send(e);
    }

    fn error(&self, s: impl Into<Text>) {
        self.emit(Event::Error(s.into()));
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
            self.st.files.values().map(FileRef::id).collect(),
        ));
        self.resume_files();
        let mut flush = rt::Interval::new(SAVE_EVERY);
        let mut maint = rt::Interval::new(Duration::from_secs(15));
        self.tell_restored();
        self.not_in_voice();
        let restored = loop {
            tokio::select! {
                biased;
                c = cmds.recv() => match c {
                    Some(Command::Shutdown) | None => break false,
                    Some(Command::Restore { backup, passphrase, here }) => {
                        if self.restore(&backup, &passphrase.0, &here) {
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
                _ = flush.tick(), if self.is_busy() => self.tick(),
                _ = maint.tick() => {
                    self.maintenance(now_millis());
                    self.tick();
                }
            }
            self.flush_early();
        };
        self.leave_call();
        self.go_offline();
        self.tell_read(Duration::ZERO);
        self.name_newcomers(None);
        self.stop_linking();
        self.dirty = true;
        self.last_save(&mut internal_rx).await;
        tokio::join!(self.net.shutdown(), self.anon.shutdown());
        let events = self.events.clone();
        drop(self); // and its lock on the profile
        if restored {
            let _ = events.try_send(Event::Restored);
        }
    }

    /// Save the state as it is in the end, after the save under way if any.
    async fn last_save(&mut self, internal_rx: &mut mpsc::UnboundedReceiver<Internal>) {
        // some more when one fails
        for _ in 0..3 {
            self.save_again = None;
            self.flush();
            let deadline = Instant::now() + LAST_SAVE;
            while self.saving.is_some() {
                let left = deadline.saturating_duration_since(Instant::now());
                match rt::timeout(left, internal_rx.recv()).await {
                    Ok(Some(i)) => self.internal(i),
                    _ => return tracing::error!("the last save does not end"),
                }
            }
            if !self.dirty {
                return;
            }
        }
    }

    /// What is sent does not wait for the next tick, as long as saves take
    /// at most half of the time.
    fn flush_early(&mut self) {
        if self.held.to_send() && self.saved_at.elapsed() >= 2 * self.save_took {
            self.flush();
        }
    }

    /// Save what changed, then send what waited for it.
    fn flush(&mut self) {
        if self.saving.is_some() || self.save_again.is_some_and(|t| Instant::now() < t) {
            return;
        }
        if self.dirty {
            self.saved_at = Instant::now();
            match self.storage.persist(&mut self.st, &self.internal_tx) {
                Persist::Failed(e) => return self.not_saved(&format!("{e:#}")),
                Persist::Pending => {
                    self.dirty = false;
                    self.saving = Some(std::mem::take(&mut self.held));
                    return;
                }
            }
        }
        let held = std::mem::take(&mut self.held);
        self.release(held);
    }

    fn not_saved(&mut self, e: &str) {
        self.dirty = true;
        self.save_again = Some(Instant::now() + SAVE_AGAIN);
        self.error(text!("Could not save: %{error}", error = e));
    }

    /// The state that `held` waited for is saved.
    fn release(&mut self, held: Held) {
        self.save_again = None;
        let Held { acks, prekeys, .. } = held;
        for ids in acks.chunks(ACKS_AT_ONCE) {
            if !self.net.send(ClientMsg::Ack { ids: ids.to_vec() }) {
                self.held.acks.extend_from_slice(ids);
            }
        }
        for m in prekeys {
            // a connection that ended is told again by the next one
            self.net.send(m);
        }
        self.send_outbox();
    }

    /// The save under way ended.
    fn saved(&mut self, r: Result<(), String>) {
        self.storage.save_ended(r.is_ok());
        self.save_took = self.saved_at.elapsed();
        let held = self.saving.take().unwrap_or_default();
        match r {
            Ok(()) => self.release(held),
            Err(e) => {
                self.held.put_back(held);
                self.not_saved(&e);
            }
        }
    }

    fn set_passphrase(&mut self, p: Option<Passphrase>) {
        let p = p.as_ref().map(|p| p.0.as_str());
        match self.storage.set_passphrase(p) {
            Ok(()) => {
                self.dirty = true;
                self.emit(Event::Passphrase(self.storage.sealer.has_passphrase()));
            }
            Err(e) => self.error(text!(
                "Could not change the passphrase: %{error}",
                error = format!("{e:#}")
            )),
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
            self.rounds.keep(&self.st.outbox);
        }
        let before = now.saturating_sub(HANDSHAKE_AGAIN_MS);
        self.st.sessions.repeat_handshakes(before);
        self.note_presence(now);
        self.expire(now);
        self.expire_statuses(now);
        self.expire_presences(Instant::now());
        self.floods.forget(now);
        self.part_from_the_gone();
        self.rekey_late(Instant::now());
        self.say_refused();
        self.share_presence();
        self.expire_linking();
        self.stop_unanswered();
        if self.connected && self.st.prekeys.needs_rotation(now) {
            self.st.prekeys.rotate_signed(now);
            self.publish_bundle();
        }
        if self.anon_connected && std::mem::take(&mut self.publish_again) {
            self.publish_devices();
        }
        self.send_waiting();
        if self.connected && self.anon_connected && self.wallet.used() && !self.stocked {
            self.stocked = true;
            let wallet = self.wallet.clone();
            rt::spawn(async move { wallet.stock_up().await });
        }
    }

    fn internal(&mut self, i: Internal) {
        match i {
            Internal::AudioDevicesChanged => {
                if self.call.as_ref().is_some_and(|c| c.audio.is_some()) {
                    self.restart_audio();
                }
            }
            Internal::Unused(d) => self.unused(d, Instant::now()),
            Internal::VideosChanged => {
                if self.call.is_some() {
                    self.emit_call();
                }
            }
            Internal::VideoEnded { source, run, error } => self.video_ended(source, run, error),
            Internal::AudioError(e) => {
                if let Some(c) = self.call.as_mut() {
                    c.audio_error = Some(e);
                    self.emit_call();
                } else if self.notes.trial.is_some() {
                    self.end_trial();
                    self.error(text!("The microphone cannot be used: %{error}", error = e));
                }
            }
            Internal::Saved(r) => self.saved(r),
            Internal::Recorded(r) => self.recorded(r),
            Internal::Opened { to, file } => self.opened(to, file),
            Internal::Reopened { id, file } => self.reopened(id, file),
            Internal::PartSent { id, part } => self.part_sent(id, part),
            Internal::FileSaved { conv, id, result } => self.file_saved(conv, id, result),
            Internal::Uploaded { id, result } => self.uploaded(id, result),
            Internal::Fetched {
                conv,
                id,
                blob,
                result,
                from_disk,
            } => self.fetched((conv, id), blob, result, from_disk),
            Internal::Previewed { conv, id, preview } => {
                self.change(conv, id, Change::Preview(preview));
            }
            Internal::Asked { id, payload } => self.asked(id, &payload),
            Internal::CopyGiven {
                key,
                to,
                code,
                seal,
                result,
            } => self.copy_given(key, to, &code, &seal, result),
            Internal::CopyTaken(copy) => self.copy_taken(copy),
            Internal::Members(all) => self.members_listed(all),
            Internal::NotDecided => self.not_decided(),
            Internal::DevicesKept(v) => {
                self.st.devices_kept = Some((v, now_millis()));
                self.devices_cost = false;
                self.dirty = true;
            }
            Internal::DevicesNotKept => self.publish_again = true,
            Internal::Devices(person, data) => self.devices_answer(person, data),
            Internal::Bundle(peer, bundle) => self.bundle_answer(peer, bundle),
        }
    }

    fn command(&mut self, c: Command) {
        self.tell_did(&c);
        match c {
            Command::LinkDevice => self.link_device(),
            Command::ConfirmDevice => self.confirm_device(),
            Command::CancelLinking => self.cancel_linking(),
            Command::JoinIdentity { code, name } => self.join_identity(&code, name),
            Command::RemoveDevice(key) => self.remove_device(key),
            Command::SetRelay(_) if self.st.removed => {
                self.error(text!("This device was removed from your identity."));
            }
            Command::SetRelay(addr) => self.set_relay(&addr),
            Command::RenameRelay(name) => self.rename_relay(&name),
            Command::AskToJoin { name, note } => self.ask_to_join(&name, &note),
            Command::ListMembers => self.list_members(),
            Command::Decide { who, what } => {
                self.decide(|req| ClientMsg::Decide { req, who, what });
            }
            Command::RefuseAll => self.decide(|req| ClientMsg::RefuseAll { req }),
            Command::AcceptInvite(Invite { id, name, relay }) => {
                self.use_relay_of(relay, "This contact");
                // as a command: our other devices add them too
                self.command(Command::AddContact { id, name });
            }
            Command::Backup(p) => self.back_up(&p),
            Command::BackUpDaily => self.back_up_daily(),
            Command::SetBackups(b) => {
                self.st.backups = b;
                self.dirty = true;
            }
            Command::SetPassphrase(p) => self.set_passphrase(p),
            Command::SetDisplayName(n) => {
                self.st.display_name = clean_name(&n);
                self.profile_changed();
            }
            Command::SetPicture(p) => self.set_picture(p),
            Command::SetStatus(s) => self.say_status(s),
            Command::SetSharing(s) => self.set_sharing(s),
            Command::SetPrivacy(p) => self.set_privacy(p),
            Command::LetCall { id, on } => self.let_call(id, on),
            Command::SetVerified { id, on } => self.set_verified(id, on),
            Command::SetAutoLock(minutes) => {
                self.st.auto_lock = minutes;
                self.dirty = true;
            }
            Command::Present => self.present(),
            Command::Lock => self.lock(),
            Command::Unlock(p) => self.unlock(&p),
            Command::AddContact { id, name } => self.add_contact(id, &name),
            Command::RenameContact { id, name } => self.rename_contact(id, &name),
            Command::RemoveContact(id) => self.remove_contact(id),
            Command::Accept(conv) => self.accept(conv),
            Command::Block(id) => self.block(id),
            Command::Unblock(id) => self.unblock(&id),
            Command::SetConvAlerts { conv, alerts } => self.set_conv_alerts(conv, alerts),
            Command::PinConv { conv, pinned } => self.pin_conv(conv, pinned),
            Command::SetLifetime { conv, secs } => self.set_lifetime(conv, secs),
            Command::LeftOutSeen(conv) => self.left_out_seen(conv),
            Command::ClearHistory(conv) => self.clear_history(conv),
            Command::MessageSound => self.sound(Sound::Message),
            Command::SetAlerts(a) => self.set_alerts(a),
            Command::MarkRead(conv) => self.mark_read(conv, None),
            Command::ReadChannel(g, channel) => self.mark_read(ConvId::Group(g), Some(channel)),
            Command::MarkUnread {
                conv,
                channel,
                from,
            } => self.mark_unread(conv, channel, from),
            Command::SetReceipts(on) => self.set_receipts(on),
            Command::WakeAt(at) => self.set_wake(at),
            Command::PinMessage { conv, id, on } => self.pin_message(conv, id, on),
            Command::SendText {
                conv,
                channel,
                body,
                reply,
            } => self.send_text(conv, channel, &body, reply, None),
            Command::EditMessage { conv, id, body } => self.change(conv, id, Change::Edit(body)),
            Command::DeleteMessage { conv, id } => self.change(conv, id, Change::Delete),
            Command::Search(text) => self.find(Query {
                text,
                ..Query::default()
            }),
            Command::Find(query) => self.find(query),
            Command::Forward {
                conv,
                id,
                to,
                channel,
            } => self.forward(conv, id, to, channel),
            Command::SetDraft {
                conv,
                channel,
                text,
            } => self.set_draft(conv, channel, text),
            Command::Typing { conv, channel } => self.type_in(conv, channel),
            Command::SetTyping(on) => self.set_typing(on),
            Command::SetLinkPreviews(on) => {
                self.st.link_previews = on;
                self.dirty = true;
            }
            Command::SetFileScan(on) => {
                self.st.file_scan = on;
                self.dirty = true;
            }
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
                original,
            } => {
                let to = Sending {
                    conv,
                    channel,
                    caption,
                    reply,
                    duration_ms: None,
                };
                self.send_bytes(to, &name, data, original);
            }
            Command::SendPaths {
                conv,
                channel,
                paths,
                caption,
                reply,
                original,
            } => {
                let to = Sending {
                    conv,
                    channel,
                    caption,
                    reply,
                    duration_ms: None,
                };
                self.send_paths(to, paths, original);
            }
            Command::SaveFile {
                conv,
                id,
                to,
                anyway,
            } => self.save_file(conv, id, to, anyway),
            Command::CancelFile { conv, id } => self.cancel_file(conv, id),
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
                self.add_members(group, members);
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
            Command::StartCall(peer) => self.start_call(peer),
            Command::AcceptCall(call) => self.accept_call(call),
            Command::DeclineCall(call) => self.decline_call(call),
            Command::JoinVoice(g) => self.join_any_voice(g),
            Command::JoinRoom { group, room } => self.join_voice(group, &room),
            Command::AddRoom { group, name } => self.add_room(group, &name),
            Command::RemoveRoom { group, name } => {
                self.edit_group(group, GroupEdit::RemoveRoom(name));
            }
            Command::SetRoomAccess { group, name, enter } => {
                self.edit_group(group, GroupEdit::SetRoom(Room { name, enter }));
            }
            Command::SetChannelAccess {
                group,
                name,
                read,
                write,
            } => self.set_channel(group, Channel { name, read, write }),
            Command::SetRole {
                group,
                id,
                name,
                color,
                moderates,
                by_bots,
            } => {
                let role = Role {
                    id: 0,
                    name,
                    color,
                    moderates,
                    by_bots,
                };
                self.set_role(group, id, role);
            }
            Command::RemoveRole { group, id } => {
                self.edit_group(group, GroupEdit::RemoveRole(id));
            }
            Command::GiveRole {
                group,
                id: role,
                member,
                on,
            } => {
                self.give_role(group, Wish { role, member, on });
            }
            Command::BanGroupMember {
                group,
                member,
                messages,
            } => self.ban(group, member, messages),
            Command::UnbanGroupMember { group, member } => {
                self.edit_group(group, GroupEdit::Unban(member));
            }
            Command::RemoveMessage { group, id } => self.remove_messages(group, &[id]),
            Command::GivePast { group, on } => {
                self.edit_group(group, GroupEdit::Past(on));
            }
            Command::ActAsBot(commands) => self.act_as_bot(commands),
            Command::SetBotAccess {
                group,
                bot,
                reads_all,
            } => {
                self.edit_group(group, GroupEdit::Bot { bot, reads_all });
            }
            Command::SendParts {
                conv,
                channel,
                body,
                reply,
                parts,
            } => self.send_parts(conv, channel, &body, reply, parts),
            Command::SetParts {
                conv,
                id,
                body,
                parts,
            } => self.change(conv, id, Change::Parts { body, parts }),
            Command::Act { conv, on, act } => self.act(conv, on, act),
            Command::Answer { to, on, answer } => self.answer_act(to, on, answer),
            Command::LeaveCall => self.end_call(),
            Command::SetMuted(m) => self.set_muted(m),
            Command::SetDeafened(d) => self.set_deafened(d),
            Command::SetVolume { id, percent } => self.set_volume(id, percent),
            Command::SetVoiceSettings(v) => self.set_voice_settings(v),
            Command::SetLoudness(l) => self.set_loudness(l),
            Command::TryMicrophone(on) => self.try_microphone(on),
            Command::SetPushToTalk(p) => self.set_push_to_talk(p),
            Command::Talk(down) => self.talk(down),
            Command::Watch(on) => self.watch(on),
            Command::ShowSizes(sizes) => self.set_sizes(sizes),
            Command::SetBackground(on) => {
                self.st.background = on;
                self.dirty = true;
            }
            Command::SetUpdates(on) => {
                self.st.updates = on;
                self.dirty = true;
            }
            Command::SetScreenSound(on) => {
                self.st.screen_sound = on;
                self.media.video.set_sound(on);
                self.dirty = true;
            }
            Command::SetSmoothScreen(on) => self.media.video.smooth.store(on, Ordering::Relaxed),
            Command::SetGraphicsCard(on) => {
                self.st.graphics_card = on;
                self.media.video.card.store(on, Ordering::Relaxed);
                self.dirty = true;
            }
            Command::SetPreferences(p) => self.set_preferences(p),
            Command::SetLanguage(l) => {
                self.st.language = l;
                self.dirty = true;
            }
            Command::SetAppearance(a) => {
                self.st.appearance = a;
                self.dirty = true;
            }
            Command::SetProxy(p) => self.set_proxy(p),
            Command::SetPicker(p) => {
                self.st.picker = p;
                self.dirty = true;
            }
            Command::ListAudioDevices => crate::audio::list_devices(self.events.clone()),
            Command::SetAudioDevices(d) => self.set_devices(d),
            Command::ShowCamera(on) => {
                let camera = What::Camera(self.st.devices.camera.clone());
                self.show(Source::Camera, on.then_some(camera));
            }
            Command::ShowScreen(choice) => {
                self.choosing_screen = None;
                let screen = choice.map(|c| match c {
                    ScreenChoice::Ask => What::Screen(None),
                    ScreenChoice::This(id) => What::Screen(Some(id)),
                });
                self.show(Source::Screen, screen);
            }
            Command::ListCameras => video::platform::list_cameras(self.events.clone()),
            Command::ListScreens => {
                self.choosing_screen = video::platform::watch_screens(self.events.clone());
            }
            Command::Shutdown | Command::Restore { .. } => {} // seen to by `run`
        }
    }
}

#[cfg(test)]
mod tests;
