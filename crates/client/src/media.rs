//! State shared between the network, the engine and the real-time audio threads.
//! Lock hold times are a few microseconds; no allocation on the send path.

use crate::congestion::Tuning;
use crate::net::Net;
use crate::rt::Instant;
use bytes::Bytes;
use hearth_crypto::media::{MediaReceiver, MediaSender};
use hearth_proto::IdentityKey;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
pub struct IncomingFrame {
    pub sender: IdentityKey,
    pub counter: u64,
    pub payload: Vec<u8>,
}

#[derive(Default)]
#[cfg_attr(not(any(native_audio, target_arch = "wasm32")), allow(dead_code))]
pub struct MediaShared {
    pub active: AtomicBool,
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
    /// Local microphone level (f32 bits).
    pub mic_level: AtomicU32,
    /// [`crate::api::VoiceSettings`] bits, read by the audio threads.
    pub voice: AtomicU8,
    net: Mutex<Option<Arc<Net>>>,
}

impl MediaShared {
    pub fn new(net: Arc<Net>) -> Arc<Self> {
        let m = Arc::new(Self::default());
        *m.net.lock() = Some(net);
        m.set_tuning(Tuning::default());
        m
    }

    pub fn set_tuning(&self, t: Tuning) {
        let packed = (t.bitrate as u64 / 100)
            | (t.frames as u64 & 0xF) << 16
            | (t.loss_pct.min(100) as u64) << 20
            | (t.max_queued as u64) << 32;
        self.tuning.store(packed, Ordering::Relaxed);
    }

    /// Current encoder settings. `loss_pct` is the worse of our path's loss
    /// and what we receive (the transport measures no loss in the browser).
    pub fn tuning(&self) -> Tuning {
        let p = self.tuning.load(Ordering::Relaxed);
        Tuning {
            bitrate: (p & 0xFFFF) as u32 * 100,
            frames: ((p >> 16) & 0xF) as u32,
            loss_pct: (((p >> 20) & 0xFF) as u32).max(self.rx_loss_pct.load(Ordering::Relaxed)),
            max_queued: (p >> 32) as u32,
        }
    }

    /// Install a new own media key. With `delay`, the switch happens later so the
    /// peers have time to receive the new key (no audible gap on rekey).
    pub fn set_sender(&self, s: MediaSender, delay: Option<std::time::Duration>) {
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

    /// Frames the mixer rebuilt so far: (FEC, DRED, concealed).
    pub fn set_recovered(&self, fec: u64, dred: u64, concealed: u64) {
        self.frames_fec.store(fec, Ordering::Relaxed);
        self.frames_dred.store(dred, Ordering::Relaxed);
        self.frames_concealed.store(concealed, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.active.store(false, Ordering::Release);
        *self.sender.lock() = None;
        *self.next_sender.lock() = None;
        self.receiver.lock().clear();
        self.inbox.lock().clear();
    }

    /// Seal and send one encoded packet of `frames` 20 ms frames (called from
    /// the encoder thread).
    pub fn send_frame(&self, frame: &[u8], frames: u32, scratch: &mut Vec<u8>) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        {
            let mut next = self.next_sender.lock();
            if next.as_ref().is_some_and(|(t, _)| Instant::now() >= *t) {
                *self.sender.lock() = next.take().map(|(_, s)| s);
            }
        }
        {
            let mut s = self.sender.lock();
            let Some(s) = s.as_mut() else { return false };
            s.seal_frames(frame, frames as u64, scratch);
        }
        let Some(net) = self.net.lock().clone() else {
            return false;
        };
        let max_queued = (self.tuning.load(Ordering::Relaxed) >> 32) as usize;
        if net.send_datagram(Bytes::copy_from_slice(scratch), max_queued) {
            self.frames_sent.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.frames_refused.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Network thread: authenticate/decrypt and hand over to the mixer.
    pub fn on_datagram(&self, d: Bytes) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let opened = self.receiver.lock().open(&d);
        match opened {
            Ok(f) => {
                self.frames_received.fetch_add(1, Ordering::Relaxed);
                let mut inbox = self.inbox.lock();
                if inbox.len() >= 512 {
                    // mixer not running / stalled: keep only recent audio
                    inbox.drain(..256);
                }
                inbox.push(IncomingFrame {
                    sender: f.sender,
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
