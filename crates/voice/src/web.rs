//! The browser's voice worker, between the AudioWorklet (sound card) and the
//! client worker, which holds the keys and the connection:
//!
//! ```text
//! worklet --20 ms of microphone--> here --Opus packet--> client worker (seal, send)
//! client worker --decrypted frames--> here --20 ms mix--> worklet (play)
//! ```
//!
//! One mixed frame goes out per captured frame, so playback runs on the sound
//! card's own clock and never drifts. The page only creates the two channels:
//! the codec and its neural networks never delay the interface. Voice messages
//! are recorded from the same frames and played over the mix.

use crate::note::{self, NoteEncoder, Player};
use crate::pipeline::MAX_BITRATE;
use crate::pipeline::{Mixer, Packet, Tune, VoiceVersions, amplify};
use crate::{FRAME, codec};
use js_sys::{Array, Float32Array, Float64Array, Object, Reflect, Uint8Array};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent, MessagePort};
use web_time::Instant;

/// How often the client worker is told levels and statistics.
const REPORT_EVERY: Duration = Duration::from_millis(100);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(s: &str);

    /// The messages of the page and of the client worker
    /// (`crates/client/src/audio/web.rs`), by `t`: those that have a field
    /// always have it.
    type Message;
    #[wasm_bindgen(method, getter)]
    fn t(this: &Message) -> String;
    // init
    #[wasm_bindgen(method, getter)]
    fn port(this: &Message) -> MessagePort;
    #[wasm_bindgen(method, getter)]
    fn client(this: &Message) -> MessagePort;
    /// Sender (32 bytes), counter (`BigInt`), payload, and whether it is the
    /// sound of a screen, of each frame; or
    /// how many a packet takes (`tune`).
    #[wasm_bindgen(method, getter)]
    fn frames(this: &Message) -> JsValue;
    // flags
    #[wasm_bindgen(method, getter)]
    fn send(this: &Message) -> bool;
    #[wasm_bindgen(method, getter)]
    fn deaf(this: &Message) -> bool;
    // gains: 32 bytes per talker, and how much louder or quieter each is
    #[wasm_bindgen(method, getter)]
    fn ids(this: &Message) -> Vec<u8>;
    #[wasm_bindgen(method, getter)]
    fn gains(this: &Message) -> Vec<f32>;
    // loudness: how much louder or quieter the microphone and all that plays
    #[wasm_bindgen(method, getter)]
    fn microphone(this: &Message) -> f32;
    #[wasm_bindgen(method, getter)]
    fn speakers(this: &Message) -> f32;
    // tune: Opus bitrate (b/s) and loss expected on the path (%)
    #[wasm_bindgen(method, getter)]
    fn bitrate(this: &Message) -> u32;
    #[wasm_bindgen(method, getter)]
    fn loss(this: &Message) -> u32;
    // the same for the light version: a bitrate of 0, no such version
    #[wasm_bindgen(method, getter, js_name = lightBitrate)]
    fn light_bitrate(this: &Message) -> u32;
    #[wasm_bindgen(method, getter, js_name = lightFrames)]
    fn light_frames(this: &Message) -> u32;
    #[wasm_bindgen(method, getter, js_name = lightLoss)]
    fn light_loss(this: &Message) -> u32;
    // finish, play
    #[wasm_bindgen(method, getter)]
    fn keep(this: &Message) -> bool;
    #[wasm_bindgen(method, getter)]
    fn id(this: &Message) -> u32;
    #[wasm_bindgen(method, getter)]
    fn data(this: &Message) -> Vec<u8>;
    // play
    #[wasm_bindgen(method, getter)]
    fn gain(this: &Message) -> f32;
}

/// Decoder complexity in the browser: the codec runs as wasm (SIMD, no
/// AVX/NEON kernels), so NoLACE is kept for 1:1 and small calls only.
fn web_complexity(streams: usize) -> i32 {
    match streams {
        0..=2 => 7,
        3..=8 => 6,
        _ => 5,
    }
}

/// `{t, ...fields}`, to a port, which takes the buffers over.
fn post(to: &MessagePort, t: &str, fields: &[(&str, JsValue)], buffers: &Array) {
    let m = Object::new();
    for (k, v) in [("t", t.into())].iter().chain(fields) {
        let _ = Reflect::set(&m, &(*k).into(), v);
    }
    if let Err(e) = to.post_message_with_transferable(&m, buffers) {
        console_error(&format!("voice worker: {t}: {e:?}"));
    }
}

fn on_message(mut f: impl FnMut(JsValue) + 'static) -> js_sys::Function {
    // for the worker's lifetime: the page ends it with the call
    Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| f(e.data()))
        .into_js_value()
        .unchecked_into()
}

/// Entry point of the voice worker (`web/src/worker.ts`): waits for the page's
/// `init`, which brings both channels. What was sent on them meanwhile is kept
/// by the browser until then.
#[wasm_bindgen]
pub fn voice_worker() {
    std::panic::set_hook(Box::new(|info| {
        console_error(&format!("voice worker panicked: {info}"));
    }));
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    scope.set_onmessage(Some(&on_message(|m| {
        let m: Message = m.unchecked_into();
        if m.t() == "init" {
            init(m.port(), m.client());
        }
    })));
}

fn init(worklet: MessagePort, client: MessagePort) {
    let voice = match Voice::new(client.clone()) {
        Ok(v) => Rc::new(RefCell::new(v)),
        Err(e) => {
            let message = format!("codec: {e}").into();
            return post(&client, "error", &[("message", message)], &Array::new());
        }
    };
    let ready = [("version", codec::version().into())];
    post(&client, "ready", &ready, &Array::new());
    client.set_onmessage(Some(&on_message({
        let voice = voice.clone();
        move |m| voice.borrow_mut().on_client(&m.unchecked_into())
    })));
    let to = worklet.clone();
    worklet.set_onmessage(Some(&on_message(move |pcm| {
        let mut voice = voice.borrow_mut();
        match voice.on_capture(&pcm.unchecked_into()) {
            Ok(mix) => {
                let _ = to.post_message_with_transferable(&mix, &Array::of1(&mix.buffer()));
            }
            Err(e) => voice.error("error", &e),
        }
    })));
    // the worklet captures from its first message on
    let _ = worklet.post_message(&JsValue::NULL);
}

struct Voice {
    client: MessagePort,
    enc: VoiceVersions,
    /// What the client wants of each version.
    tune: Tune,
    light: Option<Tune>,
    /// The voice of each talker, and the sound of their screen.
    mixer: Mixer<([u8; 32], bool)>,
    pcm: [f32; FRAME],
    out: [f32; FRAME],
    /// `send` is false when muted or not in a call, `deaf` when deafened.
    send: bool,
    deaf: bool,
    microphone: f32,
    speakers: f32,
    /// The voice message being recorded, and the one being played, with the
    /// client's number for it.
    recorder: Option<NoteEncoder>,
    player: Option<Player>,
    playing: u32,
    reported: Option<Instant>,
}

impl Voice {
    fn new(client: MessagePort) -> Result<Self, codec::Error> {
        let (enc, refused) = VoiceVersions::new()?;
        for (req, e) in refused {
            console_error(&format!("opus encoder ctl {req}: {e}"));
        }
        Ok(Self {
            client,
            enc,
            tune: Tune {
                bitrate: MAX_BITRATE,
                frames: 1,
                loss_pct: 0,
            },
            light: None,
            mixer: Mixer::new(web_complexity)?,
            pcm: [0.0; FRAME],
            out: [0.0; FRAME],
            send: false,
            deaf: false,
            microphone: 1.0,
            speakers: 1.0,
            recorder: None,
            player: None,
            playing: 0,
            reported: None,
        })
    }

    fn error(&self, t: &str, e: &str) {
        post(&self.client, t, &[("message", e.into())], &Array::new());
    }

    /// 20 ms from the microphone: sent, and answered with the next 20 ms to
    /// play.
    fn on_capture(&mut self, pcm: &Float32Array) -> Result<Float32Array, String> {
        if pcm.length() as usize != FRAME {
            return Err(format!("a capture frame of {} samples", pcm.length()));
        }
        pcm.copy_to(&mut self.pcm);
        amplify(&mut self.pcm, self.microphone);
        let failed = |e: codec::Error| format!("opus: {e}");
        if let Some(r) = &mut self.recorder {
            r.push(&self.pcm).map_err(failed)?;
        }
        let loss = self.mixer.loss_pct();
        let with_loss = |t: Tune| Tune {
            loss_pct: t.loss_pct.max(loss),
            ..t
        };
        let (tune, light) = (with_loss(self.tune), self.light.map(with_loss));
        let client = &self.client;
        let out = |p: Packet| {
            let data = Uint8Array::from(p.data);
            let buffer = data.buffer();
            let fields = [
                ("data", data.into()),
                ("version", (p.version as u8).into()),
                ("at", (p.at as f64).into()),
                ("frames", p.frames.into()),
            ];
            post(client, "packet", &fields, &Array::of1(&buffer));
        };
        (self.enc.process(&self.pcm, self.send, tune, light, out)).map_err(failed)?;
        self.mixer.mix(&mut self.out, self.deaf);
        if let Some(p) = &mut self.player {
            p.mix_into(&mut self.out);
        }
        amplify(&mut self.out, self.speakers);
        if (self.reported).is_none_or(|t| t.elapsed() >= REPORT_EVERY) {
            self.reported = Some(Instant::now());
            self.report();
        }
        Ok(Float32Array::from(&self.out[..]))
    }

    fn report(&self) {
        let voices = self.mixer.levels().filter(|((_, sound), _)| !sound);
        let (keys, levels): (Vec<[u8; 32]>, Vec<f32>) =
            voices.map(|((id, _), level)| (id, level)).unzip();
        let r = self.mixer.recovered;
        let stats = [
            r.fec as f64,
            r.dred as f64,
            r.concealed as f64,
            self.mixer.loss_pct() as f64,
            r.late as f64,
            r.skipped as f64,
        ];
        let recorder = self.recorder.as_ref();
        let player = self.player.as_ref();
        // 0 once it ended
        let total = (player.filter(|p| !p.done())).map_or(0, |p| p.duration_ms());
        let fields = [
            // smoothed RMS, as the talkers'
            ("mic", self.enc.level().into()),
            ("keys", Uint8Array::from(keys.as_flattened()).into()),
            ("levels", Float32Array::from(&levels[..]).into()),
            ("stats", Float64Array::from(&stats[..]).into()),
            ("recorded", recorder.map_or(0, |r| r.duration_ms()).into()),
            ("full", recorder.is_some_and(|r| r.is_full()).into()),
            ("playing", self.playing.into()),
            ("played", player.map_or(0, |p| p.position_ms()).into()),
            ("total", total.into()),
        ];
        post(&self.client, "levels", &fields, &Array::new());
    }

    fn on_client(&mut self, m: &Message) {
        match m.t().as_str() {
            "frames" => {
                for f in Array::from(&m.frames()).to_vec().as_chunks::<4>().0 {
                    let [sender, counter, payload, sound] = f;
                    let sender = Uint8Array::new(sender).to_vec();
                    if let (Ok(k), Ok(n)) = (sender.try_into(), u64::try_from(counter.clone())) {
                        let from = (k, sound.is_truthy());
                        self.mixer.push(from, n, Uint8Array::new(payload).to_vec());
                    }
                }
            }
            "flags" => {
                self.send = m.send();
                self.deaf = m.deaf();
            }
            "gains" => {
                let ids = m.ids();
                let ids = ids.as_chunks::<32>().0.iter();
                let both = |(id, g)| [((id, false), g), ((id, true), g)];
                self.mixer.gains = ids.copied().zip(m.gains()).flat_map(both).collect();
            }
            "loudness" => {
                self.microphone = m.microphone();
                self.speakers = m.speakers();
            }
            "tune" => {
                self.tune = Tune {
                    bitrate: m.bitrate(),
                    frames: m.frames().as_f64().unwrap_or(1.0) as usize,
                    loss_pct: m.loss(),
                };
                self.light = (m.light_bitrate() > 0).then(|| Tune {
                    bitrate: m.light_bitrate(),
                    frames: m.light_frames() as usize,
                    loss_pct: m.light_loss(),
                });
            }
            "record" => match NoteEncoder::new() {
                Ok(r) => self.recorder = Some(r),
                Err(e) => self.error("error", &format!("opus: {e}")),
            },
            "finish" => self.finish(m.keep()),
            "play" => {
                self.playing = m.id();
                self.player = None;
                match note::decode(&m.data()) {
                    Ok(pcm) => self.player = Some(Player::new(pcm, m.gain())),
                    Err(e) => self.error("note-error", &e.to_string()),
                }
            }
            "stop-play" => self.player = None,
            other => console_error(&format!("voice worker: unknown message {other:?}")),
        }
    }

    /// The recording (Ogg Opus): sent back if kept, else dropped.
    fn finish(&mut self, keep: bool) {
        let recorder = self.recorder.take();
        if !keep {
            return;
        }
        let ms = recorder.as_ref().map_or(0, |r| r.duration_ms());
        let data = match recorder.map(|r| r.finish()).transpose() {
            Ok(d) => d.map(|d| Uint8Array::from(&d[..])),
            Err(e) => return self.error("error", &format!("opus: {e}")),
        };
        let buffers = data.iter().map(|d| d.buffer()).collect::<Array>();
        let fields = [("data", data.into()), ("ms", ms.into())];
        post(&self.client, "note", &fields, &buffers);
    }
}
