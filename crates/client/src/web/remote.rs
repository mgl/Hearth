//! On the page: start the client worker and stand in for the core.

use super::video_host::{self, VideoHost};
use super::{Slot, audio_host, decode, encode, get, js_err, kind, msg, start_worker};
use crate::api::{DeviceChoice, VoiceSettings};
use crate::audio;
use crate::text::Text;
use crate::{Backend, ClientConfig, ClientHandle, Command, Event, IdentityKey};
use anyhow::{Result, anyhow};
use js_sys::{Array, Uint8Array};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use tokio::sync::mpsc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, Worker};

/// The page's side of the bridge, shared by every `ClientHandle` clone.
pub struct Bridge {
    worker: Worker,
    events: async_channel::Sender<Event>,
    started: RefCell<Option<futures_channel::oneshot::Sender<Result<IdentityKey, String>>>>,
    /// Audio of the current call, set up on the worker's request.
    audio: RefCell<HashMap<u32, audio_host::Live>>,
    video: Rc<VideoHost>,
    /// Calls that ended while their audio was still being set up.
    cancelled: RefCell<HashSet<u32>>,
    /// Microphone settings, as last reported by the core.
    voice: Cell<VoiceSettings>,
    /// Chosen microphone and speakers, as last reported by the core.
    devices: RefCell<DeviceChoice>,
    /// The calls run on the default microphone / speakers because the
    /// chosen one is missing.
    fallback: Cell<(bool, bool)>,
    _on_device_change: RefCell<Option<Closure<dyn FnMut()>>>,
    /// Bumped on each settings change, so a slow microphone reopen never
    /// overrides a later one.
    mic_generation: Cell<u32>,
    _on_message: Slot<MessageEvent>,
    _on_error: Slot<JsValue>,
}

impl Bridge {
    pub(crate) fn reconnect_now(&self) {
        let _ = self.worker.post_message(&msg("reconnect", &[]));
    }

    pub(crate) fn terminate(&self) {
        self.audio.borrow_mut().clear();
        self.worker.terminate();
    }

    pub(crate) fn pictures(&self) -> std::sync::Arc<crate::Pictures> {
        self.video.pictures.clone()
    }

    fn post(&self, m: &JsValue, transfer: &[JsValue]) {
        let t = Array::new();
        for v in transfer {
            t.push(v);
        }
        if let Err(e) = self.worker.post_message_with_transfer(m, &t) {
            tracing::warn!("page -> client worker: {}", js_err(e));
        }
    }

    /// The browser end-to-end test reads them.
    fn log_sound(&self) {
        let devices = self.devices.borrow();
        let name = |d: &Option<crate::api::AudioDevice>| {
            d.as_ref().map_or("default".to_string(), |d| d.name.clone())
        };
        tracing::debug!(
            "audio: devices: microphone {}, speakers {}",
            name(&devices.input),
            name(&devices.output)
        );
        let voice = self.voice.get();
        tracing::debug!(
            "audio: voice settings: echo cancellation {}, noise suppression {}, gain control {}",
            voice.echo_cancellation,
            voice.noise_suppression,
            voice.auto_gain
        );
    }

    fn on_message(self: &Rc<Self>, data: JsValue) {
        match kind(&data).as_str() {
            "ev" => match decode::<Event>(&get(&data, "b")) {
                Some(e) => {
                    match &e {
                        Event::Ready(s) => {
                            self.voice.set(s.voice);
                            *self.devices.borrow_mut() = s.devices.clone();
                            self.log_sound();
                        }
                        Event::VoiceSettings(v) if *v != self.voice.get() => {
                            self.voice.set(*v);
                            self.log_sound();
                            self.reopen_mics();
                        }
                        Event::DeviceChoice(d) if *d != *self.devices.borrow() => {
                            let old = self.devices.replace(d.clone());
                            self.log_sound();
                            if old.input != d.input {
                                self.reopen_mics();
                            }
                            if old.output != d.output {
                                self.set_outputs();
                            }
                        }
                        _ => {}
                    }
                    let _ = self.events.try_send(e);
                }
                None => tracing::warn!("client worker: undecodable event"),
            },
            "started" => {
                let me = IdentityKey::try_from(Uint8Array::new(&get(&data, "me")).to_vec());
                if let Some(tx) = self.started.borrow_mut().take() {
                    let _ = tx.send(me.map_err(|_| "bad identity".into()));
                }
            }
            "start-error" => {
                let m = get(&data, "message").as_string().unwrap_or_default();
                if let Some(tx) = self.started.borrow_mut().take() {
                    let _ = tx.send(Err(m));
                }
            }
            "audio-start" => {
                let id = get(&data, "id").as_f64().unwrap_or(0.0) as u32;
                let mic = get(&data, "mic").as_bool().unwrap_or(true);
                let this = self.clone();
                wasm_bindgen_futures::spawn_local(async move { this.start_audio(id, mic).await });
            }
            "audio-stop" => {
                let id = get(&data, "id").as_f64().unwrap_or(0.0) as u32;
                if self.audio.borrow_mut().remove(&id).is_none() {
                    self.cancelled.borrow_mut().insert(id);
                }
            }
            "video-worker" | "video-start" | "video-stop" => self.video.on_client(&data),
            other => tracing::warn!("page: unknown message {other:?} from the client worker"),
        }
    }

    fn notice(&self, s: Text) {
        let _ = self.events.try_send(Event::Notice(s));
    }

    /// `deviceId`s for the chosen microphone (`input`) or speakers, with a
    /// notice when the device is gone and the default is used instead.
    async fn device_id(&self, input: bool) -> Option<String> {
        let want = {
            let d = self.devices.borrow();
            if input {
                d.input.clone()
            } else {
                d.output.clone()
            }
        };
        let r = audio_host::resolve(want.as_ref(), input).await;
        let (i, o) = self.fallback.get();
        let missing = r.is_err();
        self.fallback
            .set(if input { (missing, o) } else { (i, missing) });
        match r {
            Ok(id) => id,
            Err(name) => {
                tracing::warn!("audio: {name} not found, using the default device");
                self.notice(audio::missing(&name, input));
                None
            }
        }
    }

    /// Answers [`Command::ListAudioDevices`]: only the page can enumerate.
    fn list_devices(self: &Rc<Self>) {
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let (inputs, outputs) = audio_host::list_devices(true).await.unwrap_or_else(|e| {
                tracing::warn!("audio devices: {e:#}");
                Default::default()
            });
            tracing::debug!("audio: {} inputs, {} outputs", inputs.len(), outputs.len());
            let _ = this
                .events
                .try_send(Event::AudioDevices { inputs, outputs });
        });
    }

    /// Answers [`Command::ListCameras`].
    fn list_cameras(self: &Rc<Self>) {
        let events = self.events.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let cameras = video_host::list_cameras().await.unwrap_or_else(|e| {
                tracing::warn!("cameras: {e:#}");
                Vec::new()
            });
            let _ = events.try_send(Event::Cameras(cameras));
        });
    }

    /// Something was plugged in or unplugged: refresh the lists (the
    /// settings dialog redraws them if they changed), then move calls in
    /// progress off a device that went away, or back to a chosen device that
    /// returned.
    fn on_device_change(self: &Rc<Self>) {
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let Ok((inputs, outputs)) = audio_host::list_devices(false).await else {
                return;
            };
            this.list_cameras();
            let _ = this.events.try_send(Event::AudioDevices {
                inputs: inputs.clone(),
                outputs: outputs.clone(),
            });
            if this.audio.borrow().is_empty() {
                return;
            }
            let present = |want: &Option<crate::api::AudioDevice>,
                           list: &[crate::api::AudioDevice]| {
                want.as_ref()
                    .map(|w| list.iter().any(|d| d.id == w.id || d.name == w.name))
            };
            let (want_in, want_out) = {
                let d = this.devices.borrow();
                (d.input.clone(), d.output.clone())
            };
            let (in_fallback, out_fallback) = this.fallback.get();
            // `Some(true)`: chosen and present. A change of either against the
            // fallback state means unplugged (now default) or back.
            let mic = present(&want_in, &inputs);
            let ended = this.audio.borrow().values().any(|l| l.mic_ended());
            if mic == Some(in_fallback) || ended {
                if mic == Some(true) {
                    let name = want_in.as_ref().map_or("", |d| d.name.as_str());
                    this.notice(audio::back(name));
                }
                tracing::info!("audio: microphone plugged or unplugged, reopening it");
                this.reopen_mics();
            }
            let out = present(&want_out, &outputs);
            if out == Some(out_fallback) {
                if out == Some(true) {
                    let name = want_out.as_ref().map_or("", |d| d.name.as_str());
                    this.notice(audio::back(name));
                }
                this.set_outputs();
            }
        });
    }

    /// Moves calls in progress to the chosen speakers.
    fn set_outputs(self: &Rc<Self>) {
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let id = this.device_id(false).await.unwrap_or_default();
            // the calls' contexts, so that no borrow is held across an await
            let contexts: Vec<_> = this.audio.borrow().values().map(|l| l.context()).collect();
            for ctx in contexts {
                {
                    match audio_host::set_sink(&ctx, &id).await {
                        Ok(()) => tracing::info!(
                            "audio: speakers set to {}",
                            this.devices
                                .borrow()
                                .output
                                .as_ref()
                                .map_or("the default device", |d| d.name.as_str())
                        ),
                        Err(e) => tracing::warn!("audio output: {e:#}"),
                    }
                }
            }
        });
    }

    /// Applies new settings or a new microphone to calls in progress:
    /// Chromium fixes its audio processing when the microphone is opened, so
    /// it is opened again.
    fn reopen_mics(self: &Rc<Self>) {
        let generation = self.mic_generation.get().wrapping_add(1);
        self.mic_generation.set(generation);
        let ids: Vec<u32> = (self.audio.borrow().iter())
            .filter(|(_, live)| live.has_mic())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let this = self.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let v = this.voice.get();
                let device = this.device_id(true).await;
                let s = match audio_host::open_mic(v, device.as_deref()).await {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("microphone: {e:#}");
                        return;
                    }
                };
                let current = this.mic_generation.get() == generation;
                let mut audio = this.audio.borrow_mut();
                let label = audio_host::mic_label(&s);
                match audio.get_mut(&id).filter(|_| current) {
                    Some(live) => match live.replace_mic(s) {
                        Ok(()) => tracing::info!(
                            "audio: microphone reopened ({label}; echo cancellation {}, noise suppression {}, gain control {})",
                            v.echo_cancellation,
                            v.noise_suppression,
                            v.auto_gain
                        ),
                        Err(e) => tracing::warn!("microphone: {e:#}"),
                    },
                    None => audio_host::stop_tracks(Some(&s)),
                }
            });
        }
    }

    /// Devices for a call, or for voice messages (`mic` false to play one).
    async fn start_audio(&self, id: u32, mic: bool) {
        let input = match mic {
            true => Some(self.device_id(true).await),
            false => None,
        };
        let output = self.device_id(false).await;
        let r = audio_host::start(&self.worker, id, self.voice.get(), input, output).await;
        if self.cancelled.borrow_mut().remove(&id) {
            return; // call already over: `r` is dropped, devices released
        }
        match r {
            Ok((live, port, warning)) => {
                self.audio.borrow_mut().insert(id, live);
                let mut fields = vec![("id", id.into()), ("port", port.clone().into())];
                if let Some(w) = warning {
                    fields.push(("warning", w.into()));
                }
                self.post(&msg("audio-port", &fields), &[port.into()]);
            }
            Err(e) => {
                tracing::warn!("audio: {e:#}");
                self.post(
                    &msg(
                        "audio-error",
                        &[("id", id.into()), ("message", format!("{e:#}").into())],
                    ),
                    &[],
                );
            }
        }
    }
}

/// Start the client core in a Web Worker (`web/src/worker.ts`) and return
/// a handle that forwards commands to it and receives its events. `debug`
/// turns on the worker's debug logs.
pub async fn start_remote(cfg: ClientConfig, debug: bool) -> Result<ClientHandle> {
    let worker = start_worker("client")?;
    let (events_tx, events_rx) = async_channel::unbounded();
    let (started_tx, started_rx) = futures_channel::oneshot::channel();
    let bridge = Rc::new(Bridge {
        worker: worker.clone(),
        events: events_tx,
        started: RefCell::new(Some(started_tx)),
        audio: RefCell::new(HashMap::new()),
        video: VideoHost::new(worker.clone()),
        cancelled: RefCell::new(HashSet::new()),
        voice: Cell::new(VoiceSettings::default()),
        devices: RefCell::new(DeviceChoice::default()),
        fallback: Cell::new((false, false)),
        _on_device_change: RefCell::new(None),
        mic_generation: Cell::new(0),
        _on_message: RefCell::new(None),
        _on_error: RefCell::new(None),
    });
    let weak: Weak<Bridge> = Rc::downgrade(&bridge);
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
        if let Some(b) = weak.upgrade() {
            b.on_message(e.data());
        }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    let weak: Weak<Bridge> = Rc::downgrade(&bridge);
    let on_error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        let m = format!(
            "client worker: {}",
            get(&e, "message").as_string().unwrap_or_default()
        );
        tracing::error!("{m}");
        if let Some(b) = weak.upgrade() {
            match b.started.borrow_mut().take() {
                Some(tx) => {
                    let _ = tx.send(Err(m));
                }
                None => {
                    let _ = b.events.try_send(Event::Error(m.into()));
                }
            }
        }
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    if let Some(md) = web_sys::window().and_then(|w| w.navigator().media_devices().ok()) {
        let weak: Weak<Bridge> = Rc::downgrade(&bridge);
        let on_change = Closure::<dyn FnMut()>::new(move || {
            if let Some(b) = weak.upgrade() {
                b.on_device_change();
            }
        });
        let _ =
            md.add_event_listener_with_callback("devicechange", on_change.as_ref().unchecked_ref());
        *bridge._on_device_change.borrow_mut() = Some(on_change);
    }
    *bridge._on_message.borrow_mut() = Some(on_message);
    *bridge._on_error.borrow_mut() = Some(on_error);

    let cfg = encode(&cfg).ok_or_else(|| anyhow!("config"))?;
    bridge.post(
        &msg("start", &[("cfg", cfg.into()), ("debug", debug.into())]),
        &[],
    );
    // a worker that could not start ends here: it holds the profile's lock
    let me = match started_rx.await {
        Ok(Ok(me)) => me,
        failed => {
            worker.terminate();
            return Err(match failed {
                Ok(Err(e)) => anyhow!(e),
                _ => anyhow!("client worker stopped"),
            });
        }
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Command>();
    let fwd = bridge.clone();
    wasm_bindgen_futures::spawn_local(async move {
        while let Some(c) = cmd_rx.recv().await {
            if matches!(c, Command::ListAudioDevices) {
                fwd.list_devices();
                continue;
            }
            if matches!(c, Command::ListCameras) {
                fwd.list_cameras();
                continue;
            }
            if let Some(b) = encode(&c) {
                let buf: JsValue = b.buffer().into();
                fwd.post(&msg("cmd", &[("b", b.into())]), &[buf]);
            }
        }
    });
    Ok(ClientHandle {
        cmd: cmd_tx,
        events: events_rx,
        me,
        together: crate::Together::default(),
        backend: Backend::Remote(bridge),
    })
}

impl crate::ClientHandle {
    /// Stop at once, wherever the client is with its work: for a profile to
    /// erase.
    pub fn terminate(&self) {
        self.together.leave(&self.cmd);
        if let crate::Backend::Remote(b) = &self.backend {
            b.terminate();
        }
    }
}
