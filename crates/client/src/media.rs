//! State shared between the network, the engine and the real-time audio threads.
//! Lock hold times are a few microseconds; no allocation on the send path.

use crate::congestion::Tuning;
use crate::net::Net;
use crate::rt::{self, Instant};
use bytes::Bytes;
use hearth_crypto::media::{MediaReceiver, MediaSender};
use hearth_proto::IdentityKey;
use hearth_proto::media::MediaKind;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// See [`MediaShared::rest`].
const REST: Duration = Duration::from_secs(1);

/// Monotonic ms since the first call, wrapping.
fn local_ms() -> u32 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u32
}

#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
pub struct IncomingFrame {
    pub sender: IdentityKey,
    /// Of their screen, not their voice.
    pub sound: bool,
    pub counter: u64,
    pub payload: Vec<u8>,
}

/// How loud, in percent.
pub struct Loud(AtomicU8);

impl Default for Loud {
    fn default() -> Self {
        Self(AtomicU8::new(100))
    }
}

#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
impl Loud {
    pub fn set(&self, percent: u8) {
        self.0.store(percent, Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from(self.0.load(Ordering::Relaxed)) / 100.0
    }
}

#[derive(Default)]
#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
pub struct MediaShared {
    active: AtomicBool,
    started: tokio::sync::Notify,
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    sender: Mutex<Option<MediaSender>>,
    next_sender: Mutex<Option<(Instant, MediaSender)>>,
    pub receiver: Mutex<MediaReceiver>,
    /// Decrypted frames waiting for the mixer thread.
    pub inbox: Mutex<Vec<IncomingFrame>>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub mixer_thread: Mutex<Option<std::thread::Thread>>,
    pub frames_sent: AtomicU64,
    pub frames_received: AtomicU64,
    pub frames_rejected: AtomicU64,
    pub frames_fec: AtomicU64,
    pub frames_dred: AtomicU64,
    pub frames_concealed: AtomicU64,
    /// Worst inbound loss over active streams, in percent. With the loss
    /// measured on our own path, sizes the encoder's FEC/DRED redundancy.
    pub rx_loss_pct: AtomicU32,
    /// Encoder settings and queue budget from rate adaptation
    /// ([`crate::congestion`]), packed by [`MediaShared::set_tuning`].
    tuning: AtomicU64,
    /// Media datagrams refused because the send queue was full.
    pub frames_refused: AtomicU64,
    /// Most the other members can receive from us (wire b/s, from the
    /// relay); 0: no cap.
    rate_cap: AtomicU32,
    /// Worst loss the relay measures on the other members' downlinks,
    /// percent.
    peer_loss_pct: AtomicU32,
    /// Bytes of proofs in each packet we send.
    proof_bytes: AtomicU32,
    /// Bytes of media datagrams received (as forwarded, stamp included).
    pub bytes_received: AtomicU64,
    /// Our own uplink's budget, from the rate control loop.
    own_budget: AtomicU32,
    /// One-way delay of the latest forwarded datagram: our clock minus the
    /// relay's stamp (ms, wrapping, arbitrary offset), with bit 32 set once
    /// there is one.
    owd: AtomicU64,
    /// Local microphone level (f32 bits).
    pub mic_level: AtomicU32,
    /// [`crate::api::VoiceSettings`] bits, read by the audio threads.
    pub voice: AtomicU8,
    /// [`crate::api::Loudness`], for the audio threads.
    pub microphone: Loud,
    pub speakers: Loud,
    /// How much louder or quieter to play people, when that changed: the
    /// mixer takes it.
    pub gains: Mutex<Option<HashMap<IdentityKey, f32>>>,
    net: Option<Arc<Net>>,
    pub video: crate::video::Video,
}

impl MediaShared {
    pub fn new(net: Arc<Net>) -> Arc<Self> {
        let m = Arc::new(Self {
            net: Some(net),
            ..Self::default()
        });
        m.own_budget
            .store(crate::congestion::START_WIRE, Ordering::Relaxed);
        m.set_tuning(Tuning::default());
        m
    }

    pub fn set_tuning(&self, t: Tuning) {
        let packed = (u64::from(t.bitrate) / 100)
            | (u64::from(t.frames) & 0xF) << 16
            | u64::from(t.loss_pct.min(100)) << 20
            | u64::from(t.max_queued) << 32;
        self.tuning.store(packed, Ordering::Relaxed);
    }

    /// Current encoder settings. `loss_pct` is the worst of our path's loss,
    /// what we receive (the transport measures no loss in the browser) and
    /// what the others lose on their downlinks.
    pub fn tuning(&self) -> Tuning {
        let p = self.tuning.load(Ordering::Relaxed);
        Tuning {
            bitrate: (p & 0xFFFF) as u32 * 100,
            frames: ((p >> 16) & 0xF) as u32,
            loss_pct: (((p >> 20) & 0xFF) as u32)
                .max(self.rx_loss_pct.load(Ordering::Relaxed))
                .max(self.peer_loss_pct.load(Ordering::Relaxed)),
            max_queued: (p >> 32) as u32,
        }
    }

    /// Install a new own media key. With `delay`, the switch happens later so the
    /// peers have time to receive the new key (no audible gap on rekey).
    pub fn set_sender(&self, s: MediaSender, delay: Option<std::time::Duration>) {
        // counted from the next tick of the rate control
        self.proof_bytes
            .store(s.proof_bytes() as u32, Ordering::Relaxed);
        match delay {
            Some(d) if self.sender.lock().is_some() => {
                *self.next_sender.lock() = Some((Instant::now() + d, s))
            }
            _ => {
                *self.sender.lock() = Some(s);
                *self.next_sender.lock() = None;
            }
        }
    }

    /// To our next key, if it is time. The one before is forgotten.
    pub fn change_key(&self) {
        let mut next = self.next_sender.lock();
        if next.as_ref().is_some_and(|(t, _)| Instant::now() >= *t) {
            *self.sender.lock() = next.take().map(|(_, s)| s);
        }
    }

    /// Frames the mixer rebuilt so far: (FEC, DRED, concealed).
    #[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
    pub fn set_recovered(&self, fec: u64, dred: u64, concealed: u64) {
        self.frames_fec.store(fec, Ordering::Relaxed);
        self.frames_dred.store(dred, Ordering::Relaxed);
        self.frames_concealed.store(concealed, Ordering::Relaxed);
    }

    /// Cap and the others' downlink loss from the relay
    /// ([`hearth_proto::ServerMsg::RateCap`]), applied at once: the encoder
    /// takes them with its next packet.
    pub fn set_rate_cap(&self, bps: u32, loss_pct: u32) {
        let bps = if bps >= crate::congestion::MAX_WIRE {
            0
        } else {
            bps
        };
        self.rate_cap.store(bps, Ordering::Relaxed);
        self.peer_loss_pct.store(loss_pct, Ordering::Relaxed);
        let loss = self.tuning.load(Ordering::Relaxed) >> 20 & 0xFF;
        self.apply_budgets(self.own_budget.load(Ordering::Relaxed), loss);
    }

    /// Set the encoder from our uplink's budget and the relay's cap.
    pub fn apply_budgets(&self, own: u32, loss_pct: u64) -> Tuning {
        self.own_budget.store(own, Ordering::Relaxed);
        let cap = self.rate_cap().unwrap_or(u32::MAX);
        let t = Tuning::for_budget(
            own.min(cap),
            loss_pct as u32,
            self.proof_bytes.load(Ordering::Relaxed),
        );
        self.set_tuning(t);
        t
    }

    pub fn rate_cap(&self) -> Option<u32> {
        match self.rate_cap.load(Ordering::Relaxed) {
            0 => None,
            b => Some(b),
        }
    }

    /// Latest one-way delay sample (see `owd`).
    pub fn one_way_delay(&self) -> Option<u32> {
        let v = self.owd.load(Ordering::Relaxed);
        (v >> 32 != 0).then_some(v as u32)
    }

    /// Whether a call is in progress.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Release);
        if on {
            self.started.notify_waiters();
        }
    }

    /// Outside of calls, what looks after them rests until one starts, or for
    /// [`REST`] at most: it may have to stop.
    pub async fn rest(&self) {
        let started = self.started.notified();
        if !self.is_active() {
            let _ = rt::timeout(REST, started).await;
        }
    }

    pub fn reset(&self) {
        self.set_active(false);
        self.rate_cap.store(0, Ordering::Relaxed);
        self.peer_loss_pct.store(0, Ordering::Relaxed);
        self.owd.store(0, Ordering::Relaxed);
        *self.sender.lock() = None;
        *self.next_sender.lock() = None;
        self.receiver.lock().clear();
        self.video.reset();
        self.inbox.lock().clear();
    }

    /// Seal and send one encoded packet of `frames` 20 ms frames (called from
    /// the encoder thread).
    pub fn send_frame(&self, frame: &[u8], frames: u32, scratch: &mut Vec<u8>) -> bool {
        if !self.is_active() {
            return false;
        }
        self.change_key();
        {
            let mut s = self.sender.lock();
            let Some(s) = s.as_mut() else { return false };
            s.seal_frames(frame, u64::from(frames), scratch);
        }
        let Some(net) = &self.net else { return false };
        // behind what our videos may have in the queue
        let max_queued =
            (self.tuning.load(Ordering::Relaxed) >> 32) as usize + self.video.queue_room();
        if net.send_datagram(Bytes::copy_from_slice(scratch), max_queued) {
            self.frames_sent.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.frames_refused.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Packets of voice and of video that left.
    pub fn packets_sent(&self) -> u64 {
        self.frames_sent.load(Ordering::Relaxed) + self.video.packets_sent.load(Ordering::Relaxed)
    }

    /// Send a packet of our videos, unless more than `max_queued` bytes would
    /// wait.
    pub fn send_sealed(&self, packet: Bytes, max_queued: usize) -> bool {
        (self.net.as_ref()).is_some_and(|n| n.send_datagram(packet, max_queued))
    }

    /// Network thread: authenticate/decrypt and hand over to the mixer.
    pub fn on_datagram(&self, d: Bytes) {
        if !self.is_active() {
            return;
        }
        let Some((relay_ms, d)) = hearth_proto::media::unstamp(&d) else {
            self.frames_rejected.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let len = d.len();
        let opened = self.receiver.lock().open(d);
        match opened {
            Ok(f) => {
                self.bytes_received.fetch_add(
                    (len + hearth_proto::media::STAMP_LEN) as u64,
                    Ordering::Relaxed,
                );
                let owd = local_ms().wrapping_sub(relay_ms);
                self.owd.store(1 << 32 | u64::from(owd), Ordering::Relaxed);
                self.frames_received.fetch_add(1, Ordering::Relaxed);
                if matches!(f.kind, MediaKind::Video | MediaKind::Control) {
                    return self.video.on_packet(f.sender, f.kind, f.payload);
                }
                let mut inbox = self.inbox.lock();
                if inbox.len() >= 512 {
                    // mixer not running / stalled: keep only recent audio
                    inbox.drain(..256);
                }
                inbox.push(IncomingFrame {
                    sender: f.sender,
                    sound: f.kind == MediaKind::Sound,
                    counter: f.counter,
                    payload: f.payload,
                });
                drop(inbox);
                #[cfg(target_arch = "wasm32")]
                crate::audio::wake(self);
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(t) = self.mixer_thread.lock().as_ref() {
                    t.unpark();
                }
            }
            Err(_) => {
                self.frames_rejected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::media::{MediaKey, OwnKey};
    use hearth_crypto::prims::random;

    #[tokio::test(start_paused = true)]
    async fn between_calls_there_is_rest_until_one_starts() {
        let m = Arc::new(MediaShared::default());
        let rests = async |m: &MediaShared| {
            let t = tokio::time::Instant::now();
            m.rest().await;
            t.elapsed()
        };
        assert!(rests(&m).await >= REST);
        let starts = m.clone();
        tokio::spawn(async move {
            tokio::time::sleep(REST / 4).await;
            starts.set_active(true);
        });
        assert!(rests(&m).await < REST / 2);
        assert_eq!(rests(&m).await, Duration::ZERO, "during a call");
        m.set_active(false);
        assert!(!m.is_active() && rests(&m).await >= REST);
    }

    #[test]
    fn the_encoder_covers_the_worst_known_loss() {
        let m = MediaShared::default();
        let loss = |m: &MediaShared| m.tuning().loss_pct;
        // our own path's loss, with the settings for our uplink's budget
        m.apply_budgets(20_000, 5);
        let t = crate::congestion::Tuning::for_budget(20_000, 5, 0);
        assert!(t.frames > 1);
        // (the bitrate is kept in steps of 100 b/s)
        let bitrate = t.bitrate / 100 * 100;
        assert_eq!(m.tuning(), crate::congestion::Tuning { bitrate, ..t });
        // the others lose more on their downlinks: that counts, with the cap
        m.set_rate_cap(40_000, 12);
        assert_eq!((m.rate_cap(), loss(&m)), (Some(40_000), 12));
        // what we receive, when worse
        m.rx_loss_pct.store(20, Ordering::Relaxed);
        assert_eq!(loss(&m), 20);
        m.rx_loss_pct.store(0, Ordering::Relaxed);
        // the cap lifted, a smaller loss than ours
        m.set_rate_cap(crate::congestion::MAX_WIRE, 3);
        assert_eq!((m.rate_cap(), loss(&m)), (None, 5));
        // a call ends: nothing from the relay holds any more
        m.set_rate_cap(40_000, 12);
        m.reset();
        assert_eq!((m.rate_cap(), loss(&m)), (None, 5));
    }

    /// A sender, with its identity and the key to receive from it.
    fn sender(epoch: u32) -> (MediaSender, IdentityKey, MediaKey) {
        let (peer, key) = (random(), OwnKey::new(1));
        (MediaSender::new(&peer, epoch, &key), peer, key.given_to(0))
    }

    #[test]
    fn received_media_is_counted_and_timed_against_the_relays_clock() {
        let m = MediaShared::default();
        let (mut s, peer, key) = sender(1);
        m.receiver.lock().add_key(peer, 1, &key);
        let mut packet = Vec::new();
        let mut datagram = |relay_ms| {
            s.seal(b"opus", &mut packet);
            Bytes::from(hearth_proto::media::stamp(relay_ms, &packet))
        };
        m.on_datagram(datagram(0));
        assert_eq!(m.frames_received.load(Ordering::Relaxed), 0, "no call");
        m.set_active(true);
        assert_eq!(m.one_way_delay(), None);
        let d = datagram(7000);
        let len = d.len() as u64;
        m.on_datagram(d);
        let first = m.one_way_delay().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        m.on_datagram(datagram(7000));
        let later = m.one_way_delay().unwrap().wrapping_sub(first);
        assert!((30..5000).contains(&later), "{later} ms later");
        m.on_datagram(datagram(17_000));
        let ahead = first.wrapping_sub(m.one_way_delay().unwrap());
        assert!((5000..=10_000).contains(&ahead), "stamped 10 s later");
        assert_eq!(m.bytes_received.load(Ordering::Relaxed), 3 * len);
        assert_eq!(m.frames_received.load(Ordering::Relaxed), 3);
        assert_eq!(m.inbox.lock()[0].payload, b"opus");
        // a delay of zero is a delay
        m.owd.store(1 << 32, Ordering::Relaxed);
        assert_eq!(m.one_way_delay(), Some(0));
    }

    #[test]
    fn what_a_participant_forges_is_not_heard() {
        let m = MediaShared::default();
        m.set_active(true);
        let (alice, key) = (random(), OwnKey::new(2));
        m.receiver.lock().add_key(alice, 1, &key.given_to(0));
        // the other participant has Alice's key, but not our proof
        let theirs = key.given_to(1);
        let guess = OwnKey {
            secret: theirs.secret,
            proofs: vec![theirs.proof.unwrap().key; 2],
        };
        let mut packet = Vec::new();
        let mut hear = |key: &OwnKey| {
            MediaSender::new(&alice, 1, key).seal(b"opus", &mut packet);
            m.on_datagram(hearth_proto::media::stamp(0, &packet).into());
            (
                m.inbox.lock().len(),
                m.frames_rejected.load(Ordering::Relaxed),
            )
        };
        assert_eq!(hear(&guess), (0, 1));
        assert_eq!(hear(&key), (1, 1));
    }

    #[test]
    fn the_encoder_leaves_room_for_the_proofs() {
        let m = MediaShared::default();
        let bitrate = |others| {
            let s = MediaSender::new(&random(), 1, &OwnKey::new(others));
            m.set_sender(s, None);
            m.apply_budgets(crate::congestion::MAX_WIRE, 0).bitrate
        };
        assert_eq!(bitrate(4), bitrate(1) - 4 * 4 * 8 * 50);
    }

    #[test]
    fn a_new_key_waits_for_the_peers_only_when_one_is_in_use() {
        let m = MediaShared::default();
        let epoch = |m: &MediaShared| m.sender.lock().as_ref().map(|s| s.epoch);
        let delay = std::time::Duration::from_secs(60);
        m.set_sender(sender(1).0, Some(delay));
        assert_eq!(epoch(&m), Some(1), "the first key: at once");
        assert!(m.next_sender.lock().is_none());
        let t = Instant::now();
        m.set_sender(sender(2).0, Some(delay));
        assert_eq!(epoch(&m), Some(1), "the peers may not have the next yet");
        assert!(m.next_sender.lock().as_ref().unwrap().0 >= t + delay);
        m.set_active(true);
        m.send_frame(b"opus", 1, &mut Vec::new());
        assert_eq!(epoch(&m), Some(1), "still too early");
        m.next_sender.lock().as_mut().unwrap().0 = Instant::now();
        m.change_key();
        assert_eq!(epoch(&m), Some(2), "in use from its time on");
        m.set_sender(sender(4).0, Some(delay));
        m.set_sender(sender(3).0, None);
        assert_eq!(epoch(&m), Some(3));
        assert!(m.next_sender.lock().is_none(), "the pending one is dropped");
    }

    #[test]
    fn rebuilt_frames_are_reported_by_means() {
        let m = MediaShared::default();
        m.set_recovered(1, 2, 3);
        let n = |c: &AtomicU64| c.load(Ordering::Relaxed);
        assert_eq!(
            (n(&m.frames_fec), n(&m.frames_dred), n(&m.frames_concealed)),
            (1, 2, 3)
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn frames_past_the_queue_budget_are_refused() {
        let [(link, _send, _recv), _peer] = crate::net::link::tcp_pair(16);
        let (net, _out) = Net::fake();
        net.go_live(link);
        let net = Arc::new(net);
        let m = MediaShared::new(net.clone());
        m.set_active(true);
        m.set_sender(sender(1).0, None);
        let max_queued = 1000;
        m.set_tuning(Tuning {
            max_queued,
            ..Tuning::default()
        });
        let mut scratch = Vec::new();
        // the session's tasks do not run meanwhile: nothing leaves
        let sent = (0..100)
            .filter(|_| m.send_frame(&[0; 80], 1, &mut scratch))
            .count();
        assert_eq!(sent, max_queued as usize / scratch.len());
        assert_eq!(net.queued(), sent * scratch.len());
        assert_eq!(m.frames_sent.load(Ordering::Relaxed), sent as u64);
        assert_eq!(m.frames_refused.load(Ordering::Relaxed), 100 - sent as u64);
        m.video.packets_sent.store(3, Ordering::Relaxed);
        assert_eq!(m.packets_sent(), sent as u64 + 3);
        // behind what a video may have there: 40 ms at 1.6 Mb/s
        m.video.reset();
        m.video.show(hearth_video::Source::Camera, true);
        m.video.set_budget(crate::congestion::MAX_WIRE + 1_600_000);
        assert_eq!(m.video.queue_room(), 8000);
        while m.send_frame(&[0; 80], 1, &mut scratch) {
            assert!(net.queued() <= 9000);
        }
        assert!(net.queued() > 9000 - scratch.len());
    }
}
