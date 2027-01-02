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
use crate::congestion::Tuning;
use crate::engine::Internal;
use crate::media::{MediaShared, Spoken};
use crate::text::text;
use crate::web::{Slot, get, kind, msg, post_ui};
use anyhow::Result;
use hearth_proto::IdentityKey;
use hearth_proto::media::Version;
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
        for (m, transfer) in inner.queue.take() {
            let _ = port.post_message_with_transferable(&m, &transfer);
        }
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
    /// Bitrate, frames per packet and loss, for each version.
    tuned: Cell<Option<[(u32, u32, u32); 2]>>,
    /// How loud, as last told too.
    loudness: Cell<Option<(f32, f32)>>,
    scratch: RefCell<Vec<u8>>,
    reports: Cell<u32>,
    loudest: Cell<f32>,
    /// Packets that arrived too late, silent frames skipped (diagnostics).
    late_skipped: Cell<(u64, u64)>,
    /// Messages for the voice worker sent before its port arrived.
    queue: RefCell<Vec<(js_sys::Object, Array)>>,
    /// The voice message being recorded: length so far, full.
    recording: Cell<Option<(u32, bool)>>,
    /// The number of the voice message being played (0: none), and the
    /// voice worker's last report: (number, position, length).
    playing: Cell<u32>,
    played: Cell<(u32, u32, u32)>,
}

impl AudioEngine {
    /// The page applies a new device choice to the running call itself
    /// (`getUserMedia` / `setSinkId`), without restarting the codec.
    pub const RESTART_ON_DEVICE_CHANGE: bool = false;
    /// Recorded and played by the voice worker.
    pub const VOICE_MESSAGES: bool = true;

    pub fn start_recording(&self) -> Result<()> {
        self.inner.recording.set(Some((0, false)));
        self.inner.to_voice(msg("record", &[]), Array::new());
        Ok(())
    }

    /// The recording so far, and whether it is as long as a message may be.
    pub fn recording_ms(&self) -> Option<(u32, bool)> {
        self.inner.recording.get()
    }

    /// Stop recording; the voice worker sends the message kept back, then
    /// it goes on as `Internal::Recorded`.
    pub fn stop_recording(&self, keep: bool) {
        self.inner.recording.set(None);
        self.inner
            .to_voice(msg("finish", &[("keep", keep.into())]), Array::new());
    }

    pub fn play(&self, file: Vec<u8>, gain: f32) {
        let id = self.inner.playing.get().wrapping_add(1).max(1);
        self.inner.playing.set(id);
        let data = Uint8Array::from(&file[..]);
        let fields = [
            ("id", id.into()),
            ("data", data.clone().into()),
            ("gain", gain.into()),
        ];
        let m = msg("play", &fields);
        self.inner.to_voice(m, Array::of1(&data.buffer()));
    }

    pub fn stop_playing(&self) {
        self.inner.playing.set(0);
        self.inner.to_voice(msg("stop-play", &[]), Array::new());
    }

    /// Where playback is and how long the message is (zero until the voice
    /// worker has it); `None` once it ended.
    pub fn playing(&self) -> Option<(u32, u32)> {
        let id = self.inner.playing.get();
        match self.inner.played.get() {
            _ if id == 0 => None,
            (n, ms, total) if n == id => (total > 0).then_some((ms, total)),
            _ => Some((0, 0)),
        }
    }

    /// Returns at once: the page sets up devices and codec (permission
    /// prompt included), and failures come back as `Internal::AudioError`.
    pub fn start(
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        internal: mpsc::UnboundedSender<Internal>,
        _devices: &DeviceChoice,
        mic: bool,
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
            loudness: Cell::new(None),
            scratch: RefCell::new(Vec::with_capacity(1500)),
            reports: Cell::new(0),
            loudest: Cell::new(0.0),
            late_skipped: Cell::new((0, 0)),
            queue: RefCell::new(Vec::new()),
            recording: Cell::new(None),
            playing: Cell::new(0),
            played: Cell::new((0, 0, 0)),
        });
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&inner));
        post_ui(
            &msg("audio-start", &[("id", id.into()), ("mic", mic.into())]),
            &[],
        );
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

    /// To the voice worker, or once its port is here.
    fn to_voice(&self, m: js_sys::Object, transfer: Array) {
        match self.voice() {
            Some(p) => {
                let _ = p.post_message_with_transferable(&m, &transfer);
            }
            None => self.queue.borrow_mut().push((m, transfer)),
        }
    }

    /// Tell the worker whether to send and whether to play, when it changed.
    fn sync_flags(&self, worker: &MessagePort) {
        let m = &self.media;
        let send = m.is_active() && !m.muted.load(Ordering::Relaxed);
        let deaf = m.deafened.load(Ordering::Relaxed);
        if self.flags.get() != Some((send, deaf)) {
            self.flags.set(Some((send, deaf)));
            let _ = worker.post_message(&msg(
                "flags",
                &[("send", send.into()), ("deaf", deaf.into())],
            ));
        }
        if let Some(gains) = m.gains.lock().take() {
            let (ids, gains): (Vec<_>, Vec<f32>) = gains.into_iter().unzip();
            let _ = worker.post_message(&msg(
                "gains",
                &[
                    ("ids", Uint8Array::from(ids.as_flattened()).into()),
                    ("gains", Float32Array::from(&gains[..]).into()),
                ],
            ));
        }
        let loudness = (m.microphone.gain(), m.speakers.gain());
        if self.loudness.get() != Some(loudness) {
            self.loudness.set(Some(loudness));
            let _ = worker.post_message(&msg(
                "loudness",
                &[
                    ("microphone", loudness.0.into()),
                    ("speakers", loudness.1.into()),
                ],
            ));
        }
        let (t, light) = (m.tuning(), m.light_tuning());
        let fields = |t: Tuning| (t.bitrate, t.frames, t.loss_pct);
        let tuned = [fields(t), light.map_or((0, 1, 0), fields)];
        if self.tuned.get() != Some(tuned) {
            self.tuned.set(Some(tuned));
            let _ = worker.post_message(&msg(
                "tune",
                &[
                    ("bitrate", t.bitrate.into()),
                    ("frames", t.frames.into()),
                    ("loss", t.loss_pct.into()),
                    // 0: no light version
                    ("lightBitrate", tuned[1].0.into()),
                    ("lightFrames", tuned[1].1.into()),
                    ("lightLoss", tuned[1].2.into()),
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
            a.push(&f.sound.into());
        }
        let _ = worker.post_message(&msg("frames", &[("frames", a.into())]));
    }

    fn on_voice(&self, data: JsValue) {
        match get(&data, "t").as_string().as_deref() {
            Some("packet") => {
                let p = Uint8Array::new(&get(&data, "data")).to_vec();
                let num = |k| get(&data, k).as_f64().unwrap_or(0.0);
                let version = match num("version") as u8 {
                    1 => Version::Full,
                    2 => Version::Light,
                    _ => Version::Only,
                };
                let spoken = Spoken {
                    version,
                    at: num("at") as u64,
                    frames: (num("frames") as u32).max(1),
                    data: &p,
                };
                let scratch = &mut self.scratch.borrow_mut();
                self.media.send_voice(spoken, scratch);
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
                let num = |k| get(&data, k).as_f64().unwrap_or(0.0) as u32;
                if self.recording.get().is_some() {
                    let full = get(&data, "full").as_bool().unwrap_or(false);
                    self.recording.set(Some((num("recorded"), full)));
                }
                self.played
                    .set((num("playing"), num("played"), num("total")));
            }
            Some("note") => {
                let ms = get(&data, "ms").as_f64().unwrap_or(0.0) as u32;
                let file = get(&data, "data")
                    .dyn_into::<Uint8Array>()
                    .ok()
                    .map(|d| (d.to_vec(), ms));
                let _ = self.internal.send(Internal::Recorded(Ok(file)));
            }
            Some("note-error") => {
                let m = get(&data, "message").as_string().unwrap_or_default();
                tracing::warn!("voice message: {m}");
                self.playing.set(0);
                let _ = self
                    .events
                    .try_send(Event::Error(text!("This voice message cannot be played.")));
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
