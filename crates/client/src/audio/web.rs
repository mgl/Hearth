//! Browser audio, client-worker side. The page sets up what only a window
//! can have (microphone, AudioContext, AudioWorklet, the voice worker running
//! libopus as wasm) and hands this worker a `MessagePort` to the voice worker.
//! From then on:
//!
//! ```text
//! voice worker --Opus packet--> here: seal, WebTransport datagram
//! WebTransport datagram --> here: open --decrypted frame--> voice worker
//! ```
//!
//! Neither thread is the one that draws the interface.

use crate::api::{DeviceChoice, Event};
use crate::engine::Internal;
use crate::media::MediaShared;
use crate::web::{Slot, get, kind, msg, post_ui};
use anyhow::Result;
use hearth_proto::IdentityKey;
use js_sys::{Array, BigInt, Float32Array, Float64Array, Uint8Array};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, MessagePort};

thread_local! {
    /// The running engine, for `wake` (datagrams arrive on the network task)
    /// and for the page's answers.
    static CURRENT: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
    static NEXT_ID: Cell<u32> = const { Cell::new(1) };
}

/// New decrypted frames are waiting in `media.inbox`: pass them on.
pub fn wake(_media: &MediaShared) {
    if let Some(inner) = CURRENT.with(|c| c.borrow().upgrade()) {
        inner.forward();
    }
}

/// The page's answer to `audio-start`: the port to the voice worker
/// (`audio-port`, possibly with a warning) or a failure (`audio-error`).
pub fn on_page(data: &JsValue) {
    let id = get(data, "id").as_f64().unwrap_or(0.0) as u32;
    let Some(inner) = CURRENT.with(|c| c.borrow().upgrade()) else {
        return;
    };
    if inner.id != id {
        return; // answer for a call that already ended
    }
    if let Some(m) = get(data, "warning").as_string().or_else(|| {
        (kind(data) == "audio-error").then(|| get(data, "message").as_string().unwrap_or_default())
    }) {
        tracing::warn!("audio: {m}");
        inner.fail(m);
    }
    if let Ok(port) = get(data, "port").dyn_into::<MessagePort>() {
        let weak = Rc::downgrade(&inner);
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Some(inner) = weak.upgrade() {
                inner.on_voice(e.data());
            }
        });
        port.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        *inner.on_message.borrow_mut() = Some(on_message);
        *inner.port.borrow_mut() = Some(port);
    }
}

pub struct AudioEngine {
    inner: Rc<Inner>,
}

struct Inner {
    id: u32,
    media: Arc<MediaShared>,
    events: async_channel::Sender<Event>,
    internal: mpsc::UnboundedSender<Internal>,
    /// To the voice worker, once the page has set it up.
    port: RefCell<Option<MessagePort>>,
    on_message: Slot<MessageEvent>,
    ready: Cell<bool>,
    /// (send, deaf) as last told to the voice worker.
    flags: Cell<Option<(bool, bool)>>,
    tuned: Cell<Option<(u32, u32, u32)>>,
    scratch: RefCell<Vec<u8>>,
    reports: Cell<u32>,
    loudest: Cell<f32>,
    /// Packets that arrived too late, silent frames skipped (diagnostics).
    late_skipped: Cell<(u64, u64)>,
}

impl AudioEngine {
    /// The page applies a new device choice to the running call itself
    /// (`getUserMedia` / `setSinkId`), without restarting the codec.
    pub const RESTART_ON_DEVICE_CHANGE: bool = false;
    /// Recorded and played in the browser next.
    pub const VOICE_MESSAGES: bool = false;

    // Voice messages: never called, `VOICE_MESSAGES` is false.
    pub fn start_recording(&self) -> Result<()> {
        Ok(())
    }
    pub fn recording_ms(&self) -> Option<(u32, bool)> {
        None
    }
    pub fn stop_recording(&self) -> Result<Option<(Vec<u8>, u32)>> {
        Ok(None)
    }
    pub fn play(&self, _file: Vec<u8>) {}
    pub fn stop_playing(&self) {}
    pub fn playing(&self) -> Option<(u32, u32)> {
        None
    }

    /// Returns at once: the page sets up devices and codec (permission
    /// prompt included), and failures come back as `Internal::AudioError`.
    pub fn start(
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        internal: mpsc::UnboundedSender<Internal>,
        _devices: &DeviceChoice,
    ) -> Result<Self> {
        let id = NEXT_ID.with(|n| n.replace(n.get().wrapping_add(1)));
        let inner = Rc::new(Inner {
            id,
            media,
            events,
            internal,
            port: RefCell::new(None),
            on_message: RefCell::new(None),
            ready: Cell::new(false),
            flags: Cell::new(None),
            tuned: Cell::new(None),
            scratch: RefCell::new(Vec::with_capacity(1500)),
            reports: Cell::new(0),
            loudest: Cell::new(0.0),
            late_skipped: Cell::new((0, 0)),
        });
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&inner));
        post_ui(&msg("audio-start", &[("id", id.into())]), &[]);
        Ok(Self { inner })
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        post_ui(&msg("audio-stop", &[("id", self.inner.id.into())]), &[]);
        if let Some(p) = self.inner.port.borrow_mut().take() {
            p.set_onmessage(None);
            p.close();
        }
        CURRENT.with(|c| *c.borrow_mut() = Weak::new());
    }
}

impl Inner {
    fn fail(&self, e: String) {
        let _ = self.internal.send(Internal::AudioError(e));
    }

    fn voice(&self) -> Option<MessagePort> {
        self.port.borrow().clone()
    }

    /// Tell the worker whether to send and whether to play, when it changed.
    fn sync_flags(&self, worker: &MessagePort) {
        let m = &self.media;
        let send = m.active.load(Ordering::Acquire) && !m.muted.load(Ordering::Relaxed);
        let deaf = m.deafened.load(Ordering::Relaxed);
        if self.flags.get() != Some((send, deaf)) {
            self.flags.set(Some((send, deaf)));
            let _ = worker.post_message(&msg(
                "flags",
                &[("send", send.into()), ("deaf", deaf.into())],
            ));
        }
        let t = m.tuning();
        let tuned = (t.bitrate, t.frames, t.loss_pct);
        if self.tuned.get() != Some(tuned) {
            self.tuned.set(Some(tuned));
            let _ = worker.post_message(&msg(
                "tune",
                &[
                    ("bitrate", t.bitrate.into()),
                    ("frames", t.frames.into()),
                    ("loss", t.loss_pct.into()),
                ],
            ));
        }
    }

    /// Decrypted frames -> voice worker.
    fn forward(&self) {
        if !self.ready.get() {
            return; // kept in the inbox (bounded) until the codec is loaded
        }
        let Some(worker) = self.voice() else { return };
        self.sync_flags(&worker);
        let frames = std::mem::take(&mut *self.media.inbox.lock());
        if frames.is_empty() {
            return;
        }
        let a = Array::new();
        for f in frames {
            a.push(&Uint8Array::from(&f.sender[..]));
            a.push(&BigInt::from(f.counter));
            a.push(&Uint8Array::from(&f.payload[..]));
        }
        let _ = worker.post_message(&msg("frames", &[("frames", a.into())]));
    }

    fn on_voice(&self, data: JsValue) {
        match get(&data, "t").as_string().as_deref() {
            Some("packet") => {
                let p = Uint8Array::new(&get(&data, "data")).to_vec();
                let frames = get(&data, "frames").as_f64().unwrap_or(1.0) as u32;
                self.media
                    .send_frame(&p, frames.clamp(1, 3), &mut self.scratch.borrow_mut());
            }
            Some("levels") => {
                let mic = get(&data, "mic").as_f64().unwrap_or(0.0) as f32;
                let mic = if self.media.muted.load(Ordering::Relaxed) {
                    0.0
                } else {
                    mic
                };
                self.media.mic_level.store(mic.to_bits(), Ordering::Relaxed);
                let keys = Uint8Array::new(&get(&data, "keys")).to_vec();
                let levels = Float32Array::new(&get(&data, "levels")).to_vec();
                let talkers: Vec<(IdentityKey, f32)> = keys
                    .as_chunks::<32>()
                    .0
                    .iter()
                    .copied()
                    .zip(levels)
                    .collect();
                let loudest = talkers.iter().map(|t| t.1).fold(0f32, f32::max);
                self.loudest.set(self.loudest.get().max(loudest));
                let n = self.reports.get().wrapping_add(1);
                self.reports.set(n);
                if n.is_multiple_of(10) {
                    let m = &self.media;
                    tracing::debug!(
                        "voice: mic {mic:.3}, talkers {} (loudest {:.3} over 1 s), sent {}, received {}, rebuilt fec/dred/plc {}/{}/{}, late {}, skipped {}",
                        talkers.len(),
                        self.loudest.replace(0.0),
                        m.frames_sent.load(Ordering::Relaxed),
                        m.frames_received.load(Ordering::Relaxed),
                        m.frames_fec.load(Ordering::Relaxed),
                        m.frames_dred.load(Ordering::Relaxed),
                        m.frames_concealed.load(Ordering::Relaxed),
                        self.late_skipped.get().0,
                        self.late_skipped.get().1,
                    );
                }
                let talkers = talkers.into_iter();
                let _ = self
                    .events
                    .try_send(Event::Levels(super::levels(talkers, mic)));
                let s = Float64Array::new(&get(&data, "stats")).to_vec();
                if let [fec, dred, concealed, loss, late, skipped] = s[..] {
                    self.media
                        .set_recovered(fec as u64, dred as u64, concealed as u64);
                    self.media.rx_loss_pct.store(loss as u32, Ordering::Relaxed);
                    self.late_skipped.set((late as u64, skipped as u64));
                }
                if let Some(w) = self.voice() {
                    self.sync_flags(&w);
                }
            }
            Some("ready") => {
                let v = get(&data, "version").as_string().unwrap_or_default();
                tracing::info!("audio: {v} (wasm worker, DRED, OSCE)");
                self.ready.set(true);
                self.forward();
            }
            Some("error") => {
                let m = get(&data, "message").as_string().unwrap_or_default();
                tracing::warn!("voice worker: {m}");
                self.fail(m);
            }
            _ => {}
        }
    }
}
