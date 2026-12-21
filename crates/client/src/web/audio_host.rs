//! On the page, for the client worker: the Window-only half of a call.
//! getUserMedia (with Chromium's echo cancellation, noise suppression and gain
//! control, as the user's [`VoiceSettings`] say), the AudioContext and its AudioWorklet (`web/voice-worklet.js`),
//! and the voice worker (`web/voice-worker.js`, libopus as wasm). The voice
//! worker then talks to the client worker over its own `MessageChannel`:
//! neither audio frames nor packets ever pass through this thread.

use super::{get, js_err as js, msg, obj};
use crate::api::{AudioDevice, VoiceSettings};
use anyhow::{Result, anyhow};
use js_sys::Array;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioContextOptions, AudioWorkletNode, AudioWorkletNodeOptions, ChannelCountMode,
    MediaStream, MediaStreamAudioSourceNode, MediaStreamConstraints, MessageChannel, MessagePort,
    Worker, WorkerOptions, WorkerType,
};

const WORKLET_URL: &str = "voice-worklet.js";
const WORKER_URL: &str = "voice-worker.js";
/// Opus's native rate; the browser resamples the devices if needed.
const RATE: f32 = 48_000.0;

/// Everything the page holds for a call, released on drop.
pub(super) struct Live {
    ctx: AudioContext,
    node: Option<AudioWorkletNode>,
    stream: Option<MediaStream>,
    source: Option<MediaStreamAudioSourceNode>,
    voice: Option<Worker>,
    resume: Closure<dyn FnMut()>,
    _on_error: Option<Closure<dyn FnMut(JsValue)>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(w) = &self.voice {
            let _ = w.post_message(&msg("stop", &[]));
            w.terminate();
        }
        if let Some(n) = &self.node {
            let _ = n.disconnect();
        }
        stop_tracks(self.stream.as_ref());
        if let Some(w) = web_sys::window() {
            for ev in ["pointerdown", "keydown"] {
                let _ =
                    w.remove_event_listener_with_callback(ev, self.resume.as_ref().unchecked_ref());
            }
        }
        let _ = self.ctx.close();
    }
}

impl Live {
    /// Opened with a microphone (not listen-only, not only to play).
    pub(super) fn has_mic(&self) -> bool {
        self.stream.is_some()
    }

    /// Swaps the microphone for `s` (opened with new settings) without
    /// interrupting the call: the new source feeds the worklet, then the old
    /// one is disconnected and its device released. A listen-only call (no
    /// microphone at start) stays listen-only.
    pub(super) fn replace_mic(&mut self, s: MediaStream) -> Result<()> {
        let (Some(node), Some(_)) = (&self.node, &self.stream) else {
            stop_tracks(Some(&s));
            return Ok(());
        };
        let source = match self.ctx.create_media_stream_source(&s) {
            Ok(src) => src,
            Err(e) => {
                stop_tracks(Some(&s));
                return Err(js(e));
            }
        };
        if let Err(e) = source.connect_with_audio_node(node) {
            stop_tracks(Some(&s));
            return Err(js(e));
        }
        if let Some(old) = self.source.replace(source) {
            let _ = old.disconnect();
        }
        stop_tracks(self.stream.replace(s).as_ref());
        Ok(())
    }

    /// The microphone stopped on its own: the device was unplugged (with the
    /// system default, Chromium does not move the track to the new default).
    pub(super) fn mic_ended(&self) -> bool {
        self.stream.as_ref().is_some_and(|s| {
            s.get_audio_tracks()
                .iter()
                .any(|t| get(&t, "readyState").as_string().as_deref() == Some("ended"))
        })
    }

    pub(super) fn context(&self) -> AudioContext {
        self.ctx.clone()
    }
}

/// Plays `ctx` on output `id` (`""` is the system default) with
/// `AudioContext.setSinkId` (Chromium 110+), bound by hand: web-sys only has
/// it under `web_sys_unstable_apis`, which the GPUI web platform cannot use.
pub(super) async fn set_sink(ctx: &AudioContext, id: &str) -> Result<()> {
    let f = js_sys::Reflect::get(ctx, &"setSinkId".into()).map_err(js)?;
    let Some(f) = f.dyn_ref::<js_sys::Function>() else {
        return Err(anyhow!("this browser cannot choose the audio output"));
    };
    let p = f.call1(ctx, &id.into()).map_err(js)?;
    JsFuture::from(js_sys::Promise::from(p)).await.map_err(js)?;
    Ok(())
}

/// Microphones and speakers, as `enumerateDevices` lists them. Chromium only
/// names devices (and gives their real ids) once the page may use the
/// microphone, so without that permission it is asked for first, the
/// microphone released right away, unless `ask` is false (a list refreshed
/// on its own must never prompt). The `default` and `communications`
/// aliases are left out: the system default is the `None` choice.
pub(super) async fn list_devices(ask: bool) -> Result<(Vec<AudioDevice>, Vec<AudioDevice>)> {
    let window = web_sys::window().ok_or_else(|| anyhow!("no window"))?;
    let md = window.navigator().media_devices().map_err(js)?;
    let enumerate = || async {
        let list = JsFuture::from(md.enumerate_devices().map_err(js)?)
            .await
            .map_err(js)?;
        Ok::<_, anyhow::Error>(Array::from(&list))
    };
    let mut list = enumerate().await?;
    let unnamed = list.iter().any(|d| {
        get(&d, "kind").as_string().as_deref() == Some("audioinput")
            && get(&d, "label").as_string().unwrap_or_default().is_empty()
    });
    if unnamed && ask {
        let c = MediaStreamConstraints::new();
        c.set_audio(&true.into());
        if let Ok(p) = md.get_user_media_with_constraints(&c)
            && let Ok(s) = JsFuture::from(p).await
        {
            stop_tracks(s.dyn_ref::<MediaStream>());
            list = enumerate().await?;
        }
    }
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    for d in list.iter() {
        let id = get(&d, "deviceId").as_string().unwrap_or_default();
        if id.is_empty() || id == "default" || id == "communications" {
            continue;
        }
        let label = get(&d, "label").as_string().unwrap_or_default();
        let (to, fallback) = match get(&d, "kind").as_string().as_deref() {
            Some("audioinput") => (&mut inputs, "Microphone"),
            Some("audiooutput") => (&mut outputs, "Audio output"),
            _ => continue,
        };
        let name = if label.is_empty() {
            format!("{fallback} {}", to.len() + 1)
        } else {
            label
        };
        to.push(AudioDevice { id, name });
    }
    Ok((inputs, outputs))
}

/// The `deviceId` to ask for: the chosen device's id if it is still there,
/// else a device with the same name (ids change when the site's data is
/// cleared), else the default (`None`, with the missing name in `Err`).
pub(super) async fn resolve(
    want: Option<&AudioDevice>,
    input: bool,
) -> std::result::Result<Option<String>, String> {
    let Some(want) = want else { return Ok(None) };
    let Ok((inputs, outputs)) = list_devices(true).await else {
        return Ok(Some(want.id.clone()));
    };
    let list = if input { inputs } else { outputs };
    list.iter()
        .find(|d| d.id == want.id)
        .or_else(|| list.iter().find(|d| d.name == want.name))
        .map(|d| Some(d.id.clone()))
        .ok_or_else(|| want.name.clone())
}

/// Opens microphone `device` (a `deviceId`, `None` for the default) with
/// Chromium's processing set as `v` says.
pub(super) async fn open_mic(v: VoiceSettings, device: Option<&str>) -> Result<MediaStream> {
    let window = web_sys::window().ok_or_else(|| anyhow!("no window"))?;
    let constraints = MediaStreamConstraints::new();
    let audio = obj(&[
        ("echoCancellation", v.echo_cancellation.into()),
        ("noiseSuppression", v.noise_suppression.into()),
        ("autoGainControl", v.auto_gain.into()),
        ("channelCount", 1.into()),
    ]);
    if let Some(id) = device {
        let _ = js_sys::Reflect::set(&audio, &"deviceId".into(), &obj(&[("exact", id.into())]));
    }
    constraints.set_audio(&audio);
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

/// The device behind the microphone stream, as the browser names it.
pub(super) fn mic_label(s: &MediaStream) -> String {
    s.get_audio_tracks()
        .get(0)
        .dyn_into::<web_sys::MediaStreamTrack>()
        .map(|t| t.label())
        .unwrap_or_default()
}

pub(super) fn stop_tracks(s: Option<&MediaStream>) {
    let Some(s) = s else { return };
    for t in s.get_tracks().iter() {
        if let Ok(t) = t.dyn_into::<web_sys::MediaStreamTrack>() {
            t.stop();
        }
    }
}

/// Set up audio for call `id` of `client` (the client worker). Returns the
/// live resources, the port to hand to the client worker, and a warning when
/// the call can only listen (no microphone).
pub(super) async fn start(
    client: &Worker,
    id: u32,
    voice: VoiceSettings,
    input: Option<Option<String>>,
    output: Option<String>,
) -> Result<(Live, MessagePort, Option<String>)> {
    let window = web_sys::window().ok_or_else(|| anyhow!("no window"))?;

    // Microphone first (`input`: its device, `None` to only play): the
    // permission prompt, if any, comes up right away. Without one the call
    // still works, listen-only.
    let (stream, warning) = match input {
        None => (None, None),
        Some(input) => match open_mic(voice, input.as_deref()).await {
            Ok(s) => {
                tracing::info!("audio: microphone {}", mic_label(&s));
                (Some(s), None)
            }
            Err(e) => (
                None,
                Some(format!("microphone unavailable ({e}): listening only")),
            ),
        },
    };

    let opts = AudioContextOptions::new();
    opts.set_sample_rate(RATE);
    opts.set_latency_hint(&"interactive".into());
    let ctx = match AudioContext::new_with_context_options(&opts) {
        Ok(c) => c,
        Err(e) => {
            stop_tracks(stream.as_ref());
            return Err(js(e));
        }
    };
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
    // from here on, dropping `live` releases everything
    let mut live = Live {
        ctx: ctx.clone(),
        node: None,
        stream: stream.clone(),
        source: None,
        voice: None,
        resume,
        _on_error: None,
    };

    JsFuture::from(
        ctx.audio_worklet()
            .map_err(js)?
            .add_module(WORKLET_URL)
            .map_err(js)?,
    )
    .await
    .map_err(|e| anyhow!("AudioWorklet {WORKLET_URL}: {}", js(e)))?;

    let node_opts = AudioWorkletNodeOptions::new();
    node_opts.set_number_of_inputs(1);
    node_opts.set_number_of_outputs(1);
    node_opts.set_output_channel_count(&Array::of1(&1.into()));
    node_opts.set_channel_count(1);
    node_opts.set_channel_count_mode(ChannelCountMode::Explicit);
    let node = AudioWorkletNode::new_with_options(&ctx, "hearth-voice", &node_opts).map_err(js)?;
    live.node = Some(node.clone());
    if let Some(s) = &stream {
        let source = ctx.create_media_stream_source(s).map_err(js)?;
        source.connect_with_audio_node(&node).map_err(js)?;
        live.source = Some(source);
    }
    node.connect_with_audio_node(&ctx.destination())
        .map_err(js)?;
    if let Some(o) = &output
        && let Err(e) = set_sink(&ctx, o).await
    {
        tracing::warn!("audio output: {e:#}");
    }

    let wopts = WorkerOptions::new();
    wopts.set_type(WorkerType::Module);
    let voice = Worker::new_with_options(WORKER_URL, &wopts).map_err(js)?;
    live.voice = Some(voice.clone());
    // a voice worker that fails to load is reported to the client worker,
    // which owns the call state
    let on_error = Closure::<dyn FnMut(JsValue)>::new({
        let client = client.clone();
        move |e: JsValue| {
            let m = get(&e, "message").as_string().unwrap_or_default();
            let _ = client.post_message(&msg(
                "audio-error",
                &[
                    ("id", id.into()),
                    ("message", format!("voice worker: {m}").into()),
                ],
            ));
        }
    });
    voice.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    live._on_error = Some(on_error);

    // worklet <-> voice worker: 20 ms audio frames
    let frames = MessageChannel::new().map_err(js)?;
    node.port()
        .map_err(js)?
        .post_message_with_transferable(
            &obj(&[("port", frames.port1().into())]),
            &Array::of1(&frames.port1()),
        )
        .map_err(js)?;
    // voice worker <-> client worker: Opus packets, decrypted frames, levels
    let packets = MessageChannel::new().map_err(js)?;
    voice
        .post_message_with_transfer(
            &msg(
                "init",
                &[
                    ("port", frames.port2().into()),
                    ("client", packets.port1().into()),
                ],
            ),
            &Array::of2(&frames.port2(), &packets.port1()),
        )
        .map_err(js)?;
    Ok((live, packets.port2(), warning))
}
