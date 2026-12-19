//! On the page, for the client worker: the Window-only half of a call.
//! getUserMedia (with Chromium's echo cancellation, noise suppression and gain
//! control), the AudioContext and its AudioWorklet (`web/voice-worklet.js`),
//! and the voice worker (`web/voice-worker.js`, libopus as wasm). The voice
//! worker then talks to the client worker over its own `MessageChannel`:
//! neither audio frames nor packets ever pass through this thread.

use super::{get, js_err as js, msg, obj};
use anyhow::{Result, anyhow};
use js_sys::Array;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioContextOptions, AudioWorkletNode, AudioWorkletNodeOptions, ChannelCountMode,
    MediaStream, MediaStreamConstraints, MessageChannel, MessagePort, Worker, WorkerOptions,
    WorkerType,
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

fn stop_tracks(s: Option<&MediaStream>) {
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
pub(super) async fn start(client: &Worker, id: u32) -> Result<(Live, MessagePort, Option<String>)> {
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
    let (stream, warning) = match mic {
        Ok(s) => (Some(s), None),
        Err(e) => (
            None,
            Some(format!("micro indisponible ({e}) : écoute seule")),
        ),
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
        ctx.create_media_stream_source(s)
            .map_err(js)?
            .connect_with_audio_node(&node)
            .map_err(js)?;
    }
    node.connect_with_audio_node(&ctx.destination())
        .map_err(js)?;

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
