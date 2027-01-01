//! The video worker: the browser's codecs (WebCodecs) between the page,
//! which opens cameras and screens and shows pictures, and the client worker,
//! which holds the keys and the connection.
//!
//! ```text
//! page --pictures of a camera or a screen--> here --frames--> client worker
//! client worker --decrypted frames--> here --BGRA pictures--> page
//! ```
//!
//! What to send is the client worker's to say (`go`, many times a second):
//! the bit rate, the size, the frame rate, a key frame, the codecs that the
//! others decode. It says so for each of the two versions of a video
//! ([`Stream`](hearth_video::packet::Stream)).

use super::webcodecs::{
    self, Callbacks, Decoder, EncodedVideoChunk, Encoder, Picture, VideoFrame, canvas_2d,
};
use super::worker::scope;
use super::{get, js_err, kind, msg, obj};
use crate::video::platform::{codec, name, number, source};
use gloo_timers::callback::Interval;
use hearth_video::codecs::{Load, MAX_PIXELS, Means, choose};
use hearth_video::picture::{fit, mirror};
use hearth_video::timing::Timing;
use hearth_video::{Codec, Codecs, Source};
use js_sys::{Array, Uint8Array};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    MessageEvent, MessagePort, OffscreenCanvas, ReadableStream, ReadableStreamDefaultReader,
};
use web_time::Instant;

/// How often to look whether a frame is due without a new picture.
const LOOK_EVERY_MS: u32 = 20;

/// Frames a decoder may be late, as in the desktop app.
const BEHIND: u32 = 24;

/// The member (in hexadecimal) and which of their videos.
type Of = (String, Source);

#[derive(Default)]
struct Videos {
    client: RefCell<Option<MessagePort>>,
    sending: RefCell<HashMap<Source, Rc<Sending>>>,
    decoding: RefCell<HashMap<Of, Rc<Decoding>>>,
}

thread_local! {
    static VIDEOS: Videos = Videos::default();
}

/// Entry point of the video worker (`web/src/worker.ts`).
pub fn video_worker_main() {
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| on_page(&e.data()));
    scope().set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget(); // for the worker's lifetime
}

fn on_page(m: &JsValue) {
    match (kind(m).as_str(), source(m)) {
        ("init", _) => {
            super::log::init("video", get(m, "debug").as_bool().unwrap_or(false));
            let client: MessagePort = get(m, "client").unchecked_into();
            let on_message =
                Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| on_client(&e.data()));
            client.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            on_message.forget();
            VIDEOS.with(|v| *v.client.borrow_mut() = Some(client));
        }
        // a stream of pictures, or pictures one by one (`picture`)
        ("capture", Some(s)) => {
            let stream = get(m, "stream").dyn_into::<ReadableStream>().ok();
            stop(s);
            match Sending::start(s, number(m, "run"), stream) {
                Ok(new) => VIDEOS.with(|v| {
                    v.sending.borrow_mut().insert(s, new);
                }),
                Err(e) => ended(s, number(m, "run"), e),
            }
        }
        ("picture", Some(s)) => {
            let picture = Picture::from(get(m, "frame"));
            if let Some(sending) = sending(s) {
                sending.capture(picture);
            }
        }
        ("stop", Some(s)) => stop(s),
        (other, _) => tracing::warn!("unknown message {other:?} from the page"),
    }
}

fn on_client(m: &JsValue) {
    let Some(s) = source(m) else { return };
    let of = || (get(m, "who").as_string().unwrap_or_default(), s);
    match kind(m).as_str() {
        "go" => {
            if let Some(sending) = sending(s) {
                sending.go(m);
            }
        }
        "frame" => {
            let decoding = VIDEOS.with(|v| {
                let mut all = v.decoding.borrow_mut();
                let new = |of: &Of| Decoding::new(of.clone());
                all.entry(of()).or_insert_with_key(new).clone()
            });
            decoding.frame(m);
        }
        "gone" => {
            let gone = VIDEOS.with(|v| v.decoding.borrow_mut().remove(&of()));
            drop(gone);
        }
        other => tracing::warn!("unknown message {other:?} from the client worker"),
    }
}

fn to_client(m: &JsValue, transfer: &Array) {
    VIDEOS.with(|v| {
        if let Some(c) = &*v.client.borrow() {
            let _ = c.post_message_with_transferable(m, transfer);
        }
    });
}

fn sending(s: Source) -> Option<Rc<Sending>> {
    VIDEOS.with(|v| v.sending.borrow().get(&s).cloned())
}

fn stop(s: Source) {
    let stopped = VIDEOS.with(|v| v.sending.borrow_mut().remove(&s));
    drop(stopped);
}

/// One of our videos ended by itself.
fn ended(s: Source, run: u32, why: JsValue) {
    let message = match get(&why, "name").as_string().as_deref() {
        Some("NotSupportedError") => {
            "this browser cannot encode video. Update your browser.".to_string()
        }
        _ => js_err(why).to_string(),
    };
    let fields = [
        ("source", name(s).into()),
        ("run", run.into()),
        ("message", message.into()),
    ];
    to_client(&msg("ended", &fields), &Array::new());
}

/// The pixels of the picture, in BGRA.
async fn copy(p: &Picture, (width, height): (u32, u32)) -> Result<Uint8Array, JsValue> {
    let data = Uint8Array::new_with_length(width * height * 4);
    let layout = obj(&[("offset", 0.into()), ("stride", (width * 4).into())]);
    let how = obj(&[
        ("format", "BGRA".into()),
        ("colorSpace", "srgb".into()),
        ("layout", Array::of1(&layout).into()),
    ]);
    JsFuture::from(p.copy_to(&data, &how)?).await?;
    Ok(data)
}

/// The same, through a canvas.
fn draw(p: &Picture, (width, height): (u32, u32)) -> Result<Uint8Array, JsValue> {
    let context = canvas_2d(&OffscreenCanvas::new(width, height)?)?;
    context.draw(p, 0, 0, width, height)?;
    let mut pixels = context.pixels(0, 0, width, height)?.data().0;
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Ok(Uint8Array::from(&pixels[..]))
}

/// The picture as the interface draws it: BGRA, mirrored if asked.
async fn to_page(of: (Option<&str>, Source), p: Picture, mirrored: bool) -> Result<(), JsValue> {
    let shown = p.visible_rect();
    let (width, height) = (number(&shown, "width"), number(&shown, "height"));
    let mut data = match copy(&p, (width, height)).await {
        Ok(data) => data,
        // Safari only copies a picture in the format that it has
        Err(_) => draw(&p, (width, height))?,
    };
    drop(p);
    if mirrored {
        let mut pixels = data.to_vec();
        mirror(&mut pixels, width);
        data = Uint8Array::from(&pixels[..]);
    }
    let (who, s) = of;
    let buffer = data.buffer();
    let mut fields = vec![
        ("source", name(s).into()),
        ("width", width.into()),
        ("height", height.into()),
        ("data", data.into()),
    ];
    if let Some(who) = who {
        fields.push(("who", who.into()));
    }
    scope().post_message_with_transfer(&msg("picture", &fields), &Array::of1(&buffer))
}

/// What the client worker wants encoded.
#[derive(Clone, Copy)]
struct Go {
    bps: u32,
    max: (u32, u32),
    fps: u32,
    read: Codecs,
    slow: bool,
    /// Movement comes before what is written.
    smooth: bool,
}

/// What the encoder is set to.
#[derive(Clone, Copy, PartialEq)]
struct Config {
    codec: Codec,
    /// On the card, if the browser listens.
    card: bool,
    size: (u32, u32),
    fps: u32,
    bps: u32,
    smooth: bool,
}

/// Of the last second, for the log.
#[derive(Default)]
struct Stats {
    captured: u32,
    encoded: u32,
    skipped: u32,
    done: u32,
    slowest: u128,
}

/// One of our videos, stopped on drop.
struct Sending {
    source: Source,
    run: u32,
    reader: Option<ReadableStreamDefaultReader>,
    previewing: Cell<bool>,
    /// The last picture captured.
    latest: RefCell<Option<Picture>>,
    /// The full version and the light one.
    lines: [Line; 2],
    _timers: [Interval; 2],
}

/// One version of a video.
struct Line {
    state: RefCell<State>,
    callbacks: Callbacks,
}

struct State {
    go: Option<Go>,
    /// Whether the last picture is yet to be encoded.
    fresh: bool,
    key: bool,
    timing: Timing,
    /// What the browser encodes, once it said so.
    means: Option<Means>,
    encoder: Option<Encoder>,
    config: Option<Config>,
    canvas: Option<OffscreenCanvas>,
    began: Instant,
    /// The pictures in the encoder: their time, when they got there, and the
    /// codec.
    started: VecDeque<(f64, Instant, (Codec, bool))>,
    stats: Stats,
}

impl Drop for Sending {
    fn drop(&mut self) {
        if let Some(r) = &self.reader {
            // its pictures end; that it may already have failed is no matter
            let cancelled = JsFuture::from(r.cancel());
            spawn_local(async move {
                let _ = cancelled.await;
            });
        }
    }
}

impl Sending {
    fn start(s: Source, run: u32, stream: Option<ReadableStream>) -> Result<Rc<Self>, JsValue> {
        let reader = (stream.as_ref())
            .map(ReadableStreamDefaultReader::new)
            .transpose()?;
        let now = Instant::now();
        let state = || State {
            go: None,
            fresh: false,
            key: false,
            timing: Timing::new(s, now),
            means: None,
            encoder: None,
            config: None,
            canvas: None,
            began: now,
            started: VecDeque::new(),
            stats: Stats::default(),
        };
        let this = Rc::new_cyclic(|weak: &Weak<Self>| {
            let with = |f: fn(&Self)| {
                let weak = weak.clone();
                move || {
                    if let Some(this) = weak.upgrade() {
                        f(&this);
                    }
                }
            };
            let line = |light: bool| {
                let (made, failed) = (weak.clone(), weak.clone());
                Line {
                    state: RefCell::new(state()),
                    callbacks: Callbacks::new(
                        move |chunk| {
                            if let Some(this) = made.upgrade() {
                                this.output(light, &chunk.unchecked_into());
                            }
                        },
                        move |e| {
                            if let Some(this) = failed.upgrade() {
                                this.fail(light, e);
                            }
                        },
                    ),
                }
            };
            Self {
                source: s,
                run,
                reader: reader.clone(),
                previewing: Cell::new(false),
                latest: RefCell::default(),
                lines: [false, true].map(line),
                _timers: [
                    Interval::new(LOOK_EVERY_MS, with(Self::encode)),
                    Interval::new(1000, with(Self::log)),
                ],
            }
        });
        let weak = Rc::downgrade(&this);
        spawn_local(async move {
            let means = webcodecs::means().await;
            tracing::debug!("the browser encodes {means:?}");
            if let Some(this) = weak.upgrade() {
                for line in &this.lines {
                    line.state.borrow_mut().means = Some(means);
                }
            }
        });
        if let Some(reader) = reader {
            spawn_local(read(Rc::downgrade(&this), reader));
        }
        Ok(this)
    }

    fn capture(self: &Rc<Self>, picture: Picture) {
        if self.source == Source::Camera && !self.previewing.get() {
            self.preview(&picture);
        }
        self.latest.replace(Some(picture));
        for line in &self.lines {
            let mut state = line.state.borrow_mut();
            state.stats.captured += 1;
            state.fresh = true;
        }
        self.encode();
    }

    /// Like a mirror, as people know themselves.
    fn preview(self: &Rc<Self>, picture: &Picture) {
        let Ok(copy) = picture.try_clone() else {
            return;
        };
        self.previewing.set(true);
        let this = self.clone();
        spawn_local(async move {
            if let Err(e) = to_page((None, this.source), copy, true).await {
                tracing::debug!("{:?}: preview: {}", this.source, js_err(e));
            }
            this.previewing.set(false);
        });
    }

    fn go(&self, m: &JsValue) {
        let light = get(m, "light").is_truthy();
        {
            let mut state = self.line(light).state.borrow_mut();
            state.go = (number(m, "bps") > 0).then(|| Go {
                bps: number(m, "bps"),
                max: (number(m, "width"), number(m, "height")),
                fps: number(m, "fps").max(1),
                read: Codecs::from_bits(number(m, "read") as u8),
                slow: get(m, "slow").is_truthy(),
                smooth: get(m, "smooth").is_truthy(),
            });
            state.key |= get(m, "key").as_bool().unwrap_or(false);
        }
        self.encode_version(light);
    }

    fn line(&self, light: bool) -> &Line {
        &self.lines[usize::from(light)]
    }

    fn encode(&self) {
        for light in [false, true] {
            self.encode_version(light);
        }
    }

    /// Encodes the last picture, if it is time to.
    fn encode_version(&self, light: bool) {
        let line = self.line(light);
        let r = match &*self.latest.borrow() {
            Some(latest) => (line.state.borrow_mut()).encode(latest, self.source, &line.callbacks),
            None => return,
        };
        match r {
            Ok(true) => {}
            Ok(false) => {
                let card = line.state.borrow().config.is_some_and(|c| c.card);
                let fields = [
                    ("source", name(self.source).into()),
                    ("light", light.into()),
                    ("card", card.into()),
                ];
                to_client(&msg("late", &fields), &Array::new());
            }
            Err(e) => self.fail(light, e),
        }
    }

    fn output(&self, light: bool, chunk: &EncodedVideoChunk) {
        let (codec, card) = self.line(light).state.borrow_mut().done(chunk.timestamp());
        let data = Uint8Array::new_with_length(chunk.byte_length());
        if let Err(e) = chunk.copy_to(&data) {
            return self.fail(light, e);
        }
        let buffer = data.buffer();
        let fields = [
            ("source", name(self.source).into()),
            ("light", light.into()),
            ("key", (chunk.kind() == "key").into()),
            ("codec", (codec as u8).into()),
            ("card", card.into()),
            ("data", data.into()),
        ];
        to_client(&msg("chunk", &fields), &Array::of1(&buffer));
    }

    fn fail(&self, light: bool, why: JsValue) {
        if self.line(light).state.borrow_mut().try_another() {
            tracing::warn!("{:?}: another encoder: {}", self.source, js_err(why));
            return;
        }
        self.end(why);
    }

    fn end(&self, why: JsValue) {
        // unless another took its place
        if sending(self.source).is_some_and(|s| s.run == self.run) {
            ended(self.source, self.run, why);
            stop(self.source);
        }
    }

    fn log(&self) {
        for (line, version) in self.lines.iter().zip(["", ", light"]) {
            let mut state = line.state.borrow_mut();
            let s = std::mem::take(&mut state.stats);
            if !version.is_empty() && state.go.is_none() {
                continue;
            }
            tracing::debug!(
                "{:?}{version}: captured {}, encoded {}, {} skipped, slowest {} ms, {} done",
                self.source,
                s.captured,
                s.encoded,
                s.skipped,
                s.slowest,
                s.done,
            );
        }
    }
}

/// The pictures of a camera or a screen, until it ends or is stopped.
async fn read(of: Weak<Sending>, reader: ReadableStreamDefaultReader) {
    loop {
        let read = JsFuture::from(reader.read()).await;
        let Some(this) = of.upgrade() else {
            // stopped: a picture that comes now is not looked at, but closed
            let frame = read.map(|r| get(&r, "value")).unwrap_or_default();
            if !frame.is_undefined() {
                drop(Picture::from(frame));
            }
            return;
        };
        match read {
            Ok(r) if get(&r, "done").is_truthy() => return,
            Ok(r) => this.capture(get(&r, "value").into()),
            Err(e) => return this.end(e),
        }
    }
}

impl State {
    /// `false`: a new picture was skipped, the encoder being late.
    fn encode(
        &mut self,
        latest: &Picture,
        source: Source,
        callbacks: &Callbacks,
    ) -> Result<bool, JsValue> {
        let now = Instant::now();
        let (Some(go), Some(means)) = (self.go, self.means) else {
            return Ok(true);
        };
        if !self.timing.is_time(now, self.fresh || self.key) {
            return Ok(true);
        }
        if self.encoder.as_ref().is_some_and(|e| e.queue_size() > 1) {
            self.stats.skipped += 1;
            self.timing.put_off(now, go.fps);
            return Ok(!self.fresh);
        }
        let size = fit((latest.display_width(), latest.display_height()), go.max);
        // a time of its own: a picture may be sent more than once
        let time = now.duration_since(self.began).as_micros() as f64;
        let picture = timed(latest, size, time, &mut self.canvas)?;
        let encoder = match &mut self.encoder {
            Some(e) => e,
            none => none.insert(Encoder::new(callbacks)?),
        };
        // small changes of the rate are not worth telling
        let bps = match (go.bps + 10_000) / 20_000 * 20_000 {
            0 => go.bps,
            rounded => rounded,
        };
        let (codec, card) = choose(go.read, means, Load::of(size, go.fps, go.slow));
        let config = Config {
            codec,
            card,
            size,
            fps: go.fps,
            bps,
            smooth: go.smooth,
        };
        if self.config != Some(config) {
            let before = self.config.replace(config);
            self.key |= before.is_none_or(|b| (b.codec, b.card) != (codec, card));
            encoder.configure(&config.to_js(source))?;
        }
        let how = obj(&[("keyFrame", self.key.into())]);
        encoder.encode(&picture, &how)?;
        self.started.push_back((time, now, (codec, card)));
        self.stats.encoded += 1;
        self.timing.made(now, go.fps, self.fresh, None);
        self.fresh = false;
        self.key = false;
        Ok(true)
    }

    /// The encoder made a frame of the picture of this time: in which codec,
    /// and whether on the card.
    fn done(&mut self, time: f64) -> (Codec, bool) {
        self.stats.done += 1;
        let mut made = (self.config).map_or((Codec::Av1, false), |c| (c.codec, c.card));
        while let Some((_, since, of)) = self.started.pop_front_if(|(t, ..)| *t <= time) {
            self.stats.slowest = self.stats.slowest.max(since.elapsed().as_millis());
            made = of;
        }
        made
    }

    /// The encoder failed: do without it, unless it was the last resort.
    fn try_another(&mut self) -> bool {
        let (Some(c), Some(means)) = (self.config, &mut self.means) else {
            return false;
        };
        if c.card {
            means.card = means.card.without(c.codec);
        } else if c.codec != Codec::Av1 {
            means.processor = means.processor.without(c.codec);
        } else {
            return false;
        }
        (self.encoder, self.config) = (None, None);
        self.started.clear();
        self.fresh = true;
        true
    }
}

impl Config {
    fn to_js(self, source: Source) -> js_sys::Object {
        let hint = match source {
            Source::Camera => "motion",
            Source::Screen if self.smooth => "motion",
            Source::Screen => "text",
        };
        let codec = (self.codec, self.card);
        webcodecs::encoder_config(codec, self.size, (self.fps, self.bps), hint)
    }
}

/// `picture` at another time. The encoder scales it: a canvas goes through the
/// GPU and back, which takes ten times as long. But the encoder knows nothing
/// of a phone held sideways.
fn timed(
    picture: &VideoFrame,
    (width, height): (u32, u32),
    time: f64,
    canvas: &mut Option<OffscreenCanvas>,
) -> Result<Picture, JsValue> {
    let turned = picture.rotation().is_some_and(|r| r != 0.0);
    if !turned && !picture.flip().unwrap_or(false) {
        return Picture::new(picture, time);
    }
    let canvas = match canvas {
        Some(c) => c,
        none => none.insert(OffscreenCanvas::new(width, height)?),
    };
    if (canvas.width(), canvas.height()) != (width, height) {
        canvas.set_width(width);
        canvas.set_height(height);
    }
    let context = canvas_2d(canvas)?;
    context.set_smoothing("medium");
    context.draw(picture, 0, 0, width, height)?;
    Picture::new(canvas, time)
}

/// A video of someone else, stopped on drop.
struct Decoding {
    of: Of,
    decoder: RefCell<Option<(Decoder, Codec)>>,
    /// The picture to show once the one being copied is.
    next: RefCell<Option<Picture>>,
    copying: Cell<bool>,
    callbacks: Callbacks,
}

impl Decoding {
    fn new(of: Of) -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let (made, failed) = (weak.clone(), weak.clone());
            Self {
                of,
                decoder: RefCell::default(),
                next: RefCell::default(),
                copying: Cell::new(false),
                callbacks: Callbacks::new(
                    move |frame| {
                        let picture = Picture::from(frame);
                        let Some(this) = made.upgrade() else { return };
                        // as the desktop app: copying it would take as much
                        let (w, h) = (picture.coded_width(), picture.coded_height());
                        if u64::from(w) * u64::from(h) > u64::from(MAX_PIXELS) {
                            tracing::debug!("{:?}: a picture of {w}x{h} is too large", this.of.1);
                            return this.broken(None);
                        }
                        this.show(picture);
                    },
                    move |e| {
                        if let Some(this) = failed.upgrade() {
                            this.broken(Some(e));
                        }
                    },
                ),
            }
        })
    }

    fn frame(&self, m: &JsValue) {
        match self.decode(m) {
            Ok(true) => {}
            Ok(false) => self.broken(None),
            Err(e) => self.broken(Some(e)),
        }
    }

    /// `false`: it takes a key frame first.
    fn decode(&self, m: &JsValue) -> Result<bool, JsValue> {
        let key = get(m, "key").is_truthy();
        let codec = codec(m).unwrap_or(Codec::Av1);
        let mut slot = self.decoder.borrow_mut();
        let decoder = match &mut *slot {
            Some((d, of)) if !d.is_closed() && *of == codec => d,
            _ if !key => return Ok(false),
            other => {
                let (new, _) = other.insert((Decoder::new(&self.callbacks)?, codec));
                new.configure(&webcodecs::decoder_config(codec))?;
                new
            }
        };
        // too far behind: it goes on with a key frame, as the desktop app
        if decoder.queue_size() >= BEHIND {
            return Ok(false);
        }
        let time = get(m, "time").as_f64().unwrap_or(0.0) * 1000.0;
        let chunk = EncodedVideoChunk::new(&obj(&[
            ("type", if key { "key" } else { "delta" }.into()),
            ("timestamp", time.into()),
            ("data", get(m, "data")),
        ]))?;
        decoder.decode(&chunk)?;
        Ok(true)
    }

    /// Nothing can be shown until a key frame.
    fn broken(&self, why: Option<JsValue>) {
        let decoder = self.decoder.take();
        let mut fields = vec![
            ("who", self.of.0.as_str().into()),
            ("source", name(self.of.1).into()),
        ];
        if let Some(e) = why {
            tracing::debug!("{:?}: {}", self.of.1, js_err(e));
            // it does not decode it after all
            fields.extend(decoder.map(|(_, codec)| ("codec", (codec as u8).into())));
        }
        to_client(&msg("broken", &fields), &Array::new());
    }

    /// One picture at a time; of those that come meanwhile, the last one.
    fn show(self: &Rc<Self>, picture: Picture) {
        self.next.replace(Some(picture));
        if self.copying.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        let of = self.of.clone();
        spawn_local(async move {
            while let Some(p) = this.upgrade().and_then(|d| d.next.take()) {
                if let Err(e) = to_page((Some(&of.0), of.1), p, false).await {
                    tracing::debug!("{:?}: {}", of.1, js_err(e));
                }
            }
            if let Some(d) = this.upgrade() {
                d.copying.set(false);
            }
        });
    }
}
