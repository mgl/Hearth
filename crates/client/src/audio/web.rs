//! Browser audio: getUserMedia (with the browser's echo cancellation, noise
//! suppression and gain control) -> AudioWorklet (`web/voice-worklet.js`) ->
//! Web Worker (`web/voice-worker.js`, libopus 1.6 as wasm) -> this page, which
//! seals the packets and sends them as WebTransport datagrams. Incoming frames
//! are opened here and handed to the worker, which mixes them for the worklet.
//!
//! The page's thread (shared with the interface) only encrypts and forwards;
//! all codec work, neural networks included, runs on the worker.

use crate::api::Event;
use crate::engine::Internal;
use crate::media::MediaShared;
use anyhow::{Result, anyhow};
use hearth_proto::IdentityKey;
use js_sys::{Array, BigInt, Float32Array, Float64Array, Object, Reflect, Uint8Array};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioContextOptions, AudioWorkletNode, AudioWorkletNodeOptions, ChannelCountMode,
    MediaStream, MediaStreamConstraints, MessageChannel, MessageEvent, Worker, WorkerOptions,
    WorkerType,
};

const WORKLET_URL: &str = "voice-worklet.js";
const WORKER_URL: &str = "voice-worker.js";

thread_local! {
    /// The running engine, for `wake` (datagrams arrive on the network task).
    static CURRENT: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
}

/// New decrypted frames are waiting in `media.inbox`: pass them to the worker.
pub fn wake(_media: &MediaShared) {
    if let Some(inner) = CURRENT.with(|c| c.borrow().upgrade()) {
        inner.forward();
    }
}

pub struct AudioEngine {
    inner: Rc<Inner>,
}

struct Inner {
    media: Arc<MediaShared>,
    events: async_channel::Sender<Event>,
    internal: mpsc::UnboundedSender<Internal>,
    live: RefCell<Option<Live>>,
    ready: Cell<bool>,
    stopped: Cell<bool>,
    /// (send, deaf) as last told to the worker.
    flags: Cell<Option<(bool, bool)>>,
    scratch: RefCell<Vec<u8>>,
    reports: Cell<u32>,
    loudest: Cell<f32>,
    /// Packets that arrived too late, silent frames skipped (diagnostics).
    late_skipped: Cell<(u64, u64)>,
}

/// Everything the browser holds for a call, released on drop.
struct Live {
    ctx: AudioContext,
    node: Option<AudioWorkletNode>,
    stream: Option<MediaStream>,
    worker: Option<Worker>,
    _on_message: Option<Closure<dyn FnMut(MessageEvent)>>,
    resume: Option<Closure<dyn FnMut()>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(w) = &self.worker {
            let _ = w.post_message(&msg("stop", &[]));
            w.terminate();
        }
        if let Some(n) = &self.node {
            let _ = n.disconnect();
        }
        if let Some(s) = &self.stream {
            for t in s.get_tracks() {
                if let Ok(t) = t.dyn_into::<web_sys::MediaStreamTrack>() {
                    t.stop();
                }
            }
        }
        if let (Some(r), Some(w)) = (&self.resume, web_sys::window()) {
            for ev in ["pointerdown", "keydown"] {
                let _ = w.remove_event_listener_with_callback(ev, r.as_ref().unchecked_ref());
            }
        }
        let _ = self.ctx.close();
    }
}

impl AudioEngine {
    /// Returns at once; devices, permission prompt and codec load happen in
    /// the background, and failures come back as `Internal::AudioError`.
    pub fn start(
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        internal: mpsc::UnboundedSender<Internal>,
    ) -> Result<Self> {
        let inner = Rc::new(Inner {
            media,
            events,
            internal,
            live: RefCell::new(None),
            ready: Cell::new(false),
            stopped: Cell::new(false),
            flags: Cell::new(None),
            scratch: RefCell::new(Vec::with_capacity(1500)),
            reports: Cell::new(0),
            loudest: Cell::new(0.0),
            late_skipped: Cell::new((0, 0)),
        });
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&inner));
        let task = inner.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = setup(&task).await
                && !task.stopped.get()
            {
                tracing::warn!("audio: {e:#}");
                task.fail(format!("{e:#}"));
                task.live.borrow_mut().take();
            }
        });
        Ok(Self { inner })
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.inner.stopped.set(true);
        self.inner.live.borrow_mut().take();
        CURRENT.with(|c| *c.borrow_mut() = Weak::new());
    }
}

fn js(e: JsValue) -> anyhow::Error {
    let s = e
        .dyn_ref::<js_sys::Error>()
        .map(|e| format!("{}: {}", e.name(), e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"));
    anyhow!(s)
}

fn obj(fields: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in fields {
        let _ = Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o
}

fn msg(t: &str, fields: &[(&str, JsValue)]) -> Object {
    let o = obj(fields);
    let _ = Reflect::set(&o, &"t".into(), &t.into());
    o
}

fn get(o: &JsValue, k: &str) -> JsValue {
    Reflect::get(o, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED)
}

async fn setup(inner: &Rc<Inner>) -> Result<()> {
    let window = web_sys::window().ok_or_else(|| anyhow!("no window"))?;

    // Microphone first: the permission prompt, if any, comes up right away.
    // Without one the call still works, listen-only.
    let constraints = MediaStreamConstraints::new();
    constraints.set_audio(&obj(&[
        ("echoCancellation", true.into()),
        ("noiseSuppression", true.into()),
        ("autoGainControl", true.into()),
        ("channelCount", 1.into()),
    ]));
    let mic = async {
        let devices = window.navigator().media_devices().map_err(js)?;
        let p = devices
            .get_user_media_with_constraints(&constraints)
            .map_err(js)?;
        JsFuture::from(p)
            .await
            .map_err(js)?
            .dyn_into::<MediaStream>()
            .map_err(|_| anyhow!("getUserMedia returned no stream"))
    }
    .await;
    let stream = match mic {
        Ok(s) => Some(s),
        Err(e) => {
            inner.fail(format!("micro indisponible ({e}) : écoute seule"));
            None
        }
    };
    if inner.stopped.get() {
        if let Some(s) = stream {
            for t in s.get_tracks() {
                if let Ok(t) = t.dyn_into::<web_sys::MediaStreamTrack>() {
                    t.stop();
                }
            }
        }
        return Ok(());
    }

    let opts = AudioContextOptions::new();
    opts.set_sample_rate(hearth_voice_rate());
    opts.set_latency_hint(&"interactive".into());
    let ctx = AudioContext::new_with_context_options(&opts).map_err(js)?;
    // Allowed once the user has interacted with the page; otherwise resume on
    // the next click or key press.
    let _ = ctx.resume();
    let resume = {
        let ctx = ctx.clone();
        Closure::<dyn FnMut()>::new(move || {
            let _ = ctx.resume();
        })
    };
    for ev in ["pointerdown", "keydown"] {
        let _ = window.add_event_listener_with_callback(ev, resume.as_ref().unchecked_ref());
    }
    *inner.live.borrow_mut() = Some(Live {
        ctx: ctx.clone(),
        node: None,
        stream: stream.clone(),
        worker: None,
        _on_message: None,
        resume: Some(resume),
    });

    JsFuture::from(
        ctx.audio_worklet()
            .map_err(js)?
            .add_module(WORKLET_URL)
            .map_err(js)?,
    )
    .await
    .map_err(|e| anyhow!("AudioWorklet {WORKLET_URL}: {}", js(e)))?;
    if inner.stopped.get() {
        return Ok(());
    }

    let node_opts = AudioWorkletNodeOptions::new();
    node_opts.set_number_of_inputs(1);
    node_opts.set_number_of_outputs(1);
    node_opts.set_output_channel_count(&Array::of1(&1.into()));
    node_opts.set_channel_count(1);
    node_opts.set_channel_count_mode(ChannelCountMode::Explicit);
    let node = AudioWorkletNode::new_with_options(&ctx, "hearth-voice", &node_opts).map_err(js)?;
    if let Some(s) = &stream {
        ctx.create_media_stream_source(s)
            .map_err(js)?
            .connect_with_audio_node(&node)
            .map_err(js)?;
    }
    node.connect_with_audio_node(&ctx.destination())
        .map_err(js)?;

    let wopts = WorkerOptions::new();
    wopts.set_type(WorkerType::Module);
    let worker = Worker::new_with_options(WORKER_URL, &wopts).map_err(js)?;
    let weak = Rc::downgrade(inner);
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
        if let Some(inner) = weak.upgrade() {
            inner.on_worker(e.data());
        }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    let on_error = Closure::<dyn FnMut(JsValue)>::new({
        let weak = Rc::downgrade(inner);
        move |e: JsValue| {
            if let Some(inner) = weak.upgrade() {
                let m = get(&e, "message").as_string().unwrap_or_default();
                inner.fail(format!("voice worker: {m}"));
            }
        }
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget(); // tiny; lives as long as the worker object

    // worklet <-> worker, directly: 20 ms frames never touch this thread
    let channel = MessageChannel::new().map_err(js)?;
    node.port()
        .map_err(js)?
        .post_message_with_transferable(
            &obj(&[("port", channel.port1().into())]),
            &Array::of1(&channel.port1()),
        )
        .map_err(js)?;
    worker
        .post_message_with_transfer(
            &msg("init", &[("port", channel.port2().into())]),
            &Array::of1(&channel.port2()),
        )
        .map_err(js)?;

    if let Some(live) = inner.live.borrow_mut().as_mut() {
        live.node = Some(node);
        live.worker = Some(worker);
        live._on_message = Some(on_message);
    }
    Ok(())
}

/// 48 kHz: Opus's native rate; the browser resamples the devices if needed.
fn hearth_voice_rate() -> f32 {
    48_000.0
}

impl Inner {
    fn fail(&self, e: String) {
        let _ = self.internal.send(Internal::AudioError(e));
    }

    fn worker(&self) -> Option<Worker> {
        self.live.borrow().as_ref()?.worker.clone()
    }

    /// Tell the worker whether to send and whether to play, when it changed.
    fn sync_flags(&self, worker: &Worker) {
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
    }

    /// Decrypted frames -> worker.
    fn forward(&self) {
        if !self.ready.get() {
            return; // kept in the inbox (bounded) until the codec is loaded
        }
        let Some(worker) = self.worker() else { return };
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

    fn on_worker(&self, data: JsValue) {
        match get(&data, "t").as_string().as_deref() {
            Some("packet") => {
                let p = Uint8Array::new(&get(&data, "data")).to_vec();
                self.media.send_frame(&p, &mut self.scratch.borrow_mut());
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
                if let Some(w) = self.worker() {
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
