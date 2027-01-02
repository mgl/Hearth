//! In the client worker: the videos of the call, between the network and the
//! video worker ([`crate::web`]), which has the browser's codec. The
//! page opens cameras and screens ([`crate::web`]).

use super::{Decode, DecoderFactory, Pictures, What};
use crate::api::Event;
use crate::engine::Internal;
use crate::media::MediaShared;
use crate::rt::{self, Instant};
use crate::web::{Slot, get, kind, msg, post_ui, webcodecs};
use clos_proto::IdentityKey;
use clos_proto::hex;
use clos_video::ladder::Ladder;
use clos_video::packet::Stream;
use clos_video::receive::Frame;
use clos_video::{Codec, Codecs, Source};
use js_sys::{Array, Uint8Array};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, MessagePort};

/// How often the video worker is told what to encode.
const GO_EVERY: Duration = Duration::from_millis(30);
/// How long a codec that the browser failed to decode is left alone: as long
/// as the desktop app leaves a graphics card.
const AGAIN: Duration = Duration::from_secs(600);

thread_local! {
    static WORKER: VideoWorker = VideoWorker::default();
    /// What the browser decodes: AV1 until it answered.
    static READS: Cell<Codecs> = const { Cell::new(Codecs::AV1) };
    /// The codecs it failed on since, and when. The video may be all that
    /// was wrong, and anyone in the call can send one: they are tried
    /// [again](AGAIN).
    static FAILED: RefCell<Vec<(Codec, Instant)>> = const { RefCell::new(Vec::new()) };
}

/// What the browser decodes at present.
fn reads() -> Codecs {
    FAILED.with(|failed| {
        let mut failed = failed.borrow_mut();
        failed.retain(|(_, at)| at.elapsed() < AGAIN);
        let all = READS.with(Cell::get);
        failed.iter().fold(all, |reads, (c, _)| reads.without(*c))
    })
}

/// The video worker, which the page starts when a first video needs it.
#[derive(Default)]
struct VideoWorker {
    asked: Cell<bool>,
    port: RefCell<Option<MessagePort>>,
    /// Sent once its port is here.
    early: RefCell<Vec<(js_sys::Object, Array)>>,
    core: RefCell<Option<Rc<Core>>>,
    on_message: Slot<MessageEvent>,
}

impl VideoWorker {
    fn post(&self, m: js_sys::Object, transfer: Array) {
        if let Some(p) = &*self.port.borrow() {
            let _ = p.post_message_with_transferable(&m, &transfer);
            return;
        }
        self.early.borrow_mut().push((m, transfer));
        if !self.asked.replace(true) {
            post_ui(&msg("video-worker", &[]), &[]);
        }
    }
}

struct Core {
    media: Arc<MediaShared>,
    internal: UnboundedSender<Internal>,
    /// The current run of each of our videos, by [`Source`], and whether
    /// pictures come.
    runs: [Cell<Option<(u32, bool)>>; 2],
    /// For each version of each source ([`Self::ladder`]).
    ladders: [RefCell<Option<Ladder>>; 4],
    next: Cell<u32>,
    pacing: Cell<bool>,
    started: Instant,
}

pub(crate) fn name(s: Source) -> &'static str {
    match s {
        Source::Camera => "camera",
        Source::Screen => "screen",
    }
}

/// Which version of a source a message is about.
pub(crate) fn stream(m: &JsValue) -> Option<Stream> {
    Some(source(m)?.version(get(m, "light").is_truthy()))
}

pub(crate) fn source(m: &JsValue) -> Option<Source> {
    let n = get(m, "source").as_string()?;
    Source::ALL.into_iter().find(|s| name(*s) == n)
}

pub(crate) fn codec(m: &JsValue) -> Option<Codec> {
    Codec::ALL.get(number(m, "codec") as usize).copied()
}

pub(crate) fn number(m: &JsValue, k: &str) -> u32 {
    get(m, k).as_f64().unwrap_or(0.0) as u32
}

pub(crate) fn unhex(s: &str) -> Option<IdentityKey> {
    let digits: Vec<u8> = (s.chars())
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    let bytes: Vec<u8> = (digits.as_chunks::<2>().0.iter())
        .map(|[a, b]| a << 4 | b)
        .collect();
    bytes.try_into().ok()
}

impl Core {
    fn ladder(&self, s: Stream) -> &RefCell<Option<Ladder>> {
        &self.ladders[2 * s.source as usize + usize::from(s.light)]
    }

    fn run(&self, s: Source) -> Option<u32> {
        self.runs[s as usize].get().map(|(run, _)| run)
    }

    fn ended(&self, m: &JsValue) {
        let Some(source) = source(m) else { return };
        let _ = self.internal.send(Internal::VideoEnded {
            source,
            run: number(m, "run"),
            error: get(m, "message").as_string(),
        });
    }

    /// Pictures come from the page.
    fn shown(self: &Rc<Self>, m: &JsValue) {
        let Some(s) = source(m) else { return };
        let run = number(m, "run");
        if self.run(s) != Some(run) {
            return;
        }
        self.runs[s as usize].set(Some((run, true)));
        for s in [s.full(), s.light()] {
            self.ladder(s).take();
        }
        self.media.video.show(s, true);
        if !self.pacing.replace(true) {
            let this = self.clone();
            rt::spawn(async move {
                while Source::ALL.iter().any(|s| this.run(*s).is_some()) {
                    this.go();
                    rt::sleep(GO_EVERY).await;
                }
                this.pacing.set(false);
            });
        }
    }

    /// Say what to encode now.
    fn go(&self) {
        let video = &self.media.video;
        for stream in Stream::ALL {
            let s = stream.source;
            if !matches!(self.runs[s as usize].get(), Some((_, true))) {
                continue;
            }
            let bps = video.encoder_rate(stream);
            if stream.light && bps.is_none() && self.ladder(stream).borrow().is_none() {
                continue; // it was never needed
            }
            let mut fields = vec![
                ("source", name(s).into()),
                ("light", stream.light.into()),
                ("bps", bps.unwrap_or(0).into()),
            ];
            if let Some(bps) = bps {
                let mut ladder = self.ladder(stream).borrow_mut();
                let smooth = video.smooth.load(Ordering::Relaxed);
                let ladder = ladder.get_or_insert_with(|| Ladder::new(s, smooth, bps));
                ladder.set_smooth(smooth, bps);
                ladder.rate(bps, Instant::now());
                let f = ladder.format();
                fields.extend([
                    ("width", f.width.into()),
                    ("height", f.height.into()),
                    ("fps", f.fps.into()),
                    ("key", video.take_key_wanted(stream).into()),
                    ("read", video.read_by_all().bits().into()),
                    ("slow", ladder.processor_too_slow().into()),
                    ("smooth", smooth.into()),
                ]);
            }
            WORKER.with(|w| w.post(msg("go", &fields), Array::new()));
        }
    }

    /// A frame came, or was late, from the card or not.
    fn timed(&self, s: Stream, late: bool, m: &JsValue) {
        if let Some(l) = &mut *self.ladder(s).borrow_mut() {
            let interval = Duration::from_secs(1) / l.format().fps;
            let spent = if late { interval } else { Duration::ZERO };
            let card = get(m, "card").is_truthy();
            l.encoded(spent, card, Instant::now());
        }
    }

    fn on_worker(&self, m: &JsValue) {
        match (kind(m).as_str(), stream(m)) {
            ("chunk", Some(s)) => {
                let data = Uint8Array::new(&get(m, "data")).to_vec();
                let key = get(m, "key").as_bool().unwrap_or(false);
                let time = self.started.elapsed().as_millis() as u32;
                let codec = codec(m).unwrap_or(Codec::Av1);
                self.media.video.send(s, (codec, key), time, data.into());
                self.timed(s, false, m);
            }
            ("late", Some(s)) => self.timed(s, true, m),
            ("broken", Some(s)) => {
                // the others have to send something else, for a while
                if let Some(c) = codec(m).filter(|c| *c != Codec::Av1) {
                    tracing::warn!("video: the browser decodes no more {c} for a while");
                    FAILED.with(|failed| {
                        let mut failed = failed.borrow_mut();
                        failed.retain(|(codec, _)| *codec != c);
                        failed.push((c, Instant::now()));
                    });
                }
                if let Some(who) = get(m, "who").as_string().and_then(|w| unhex(&w)) {
                    self.media.video.start_over(who, s.source);
                }
            }
            ("ended", _) => self.ended(m),
            (other, _) => tracing::warn!("video worker: unknown message {other:?}"),
        }
    }
}

/// A message from the page: `video-port`, `video-shown` or `video-ended`.
pub fn on_page(m: &JsValue) {
    WORKER.with(|w| {
        let Some(core) = w.core.borrow().clone() else {
            return;
        };
        match kind(m).as_str() {
            "video-shown" => core.shown(m),
            "video-ended" => core.ended(m),
            _ => {
                let Ok(port) = get(m, "port").dyn_into::<MessagePort>() else {
                    return;
                };
                let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                    core.on_worker(&e.data());
                });
                port.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
                *w.on_message.borrow_mut() = Some(on_message);
                for (m, t) in w.early.take() {
                    let _ = port.post_message_with_transferable(&m, &t);
                }
                *w.port.borrow_mut() = Some(port);
            }
        }
    });
}

pub struct Devices {
    core: Rc<Core>,
}

impl Devices {
    pub fn new(
        media: Arc<MediaShared>,
        _pictures: Arc<Pictures>,
        internal: UnboundedSender<Internal>,
        _real: bool,
    ) -> Self {
        let core = Rc::new(Core {
            media,
            internal,
            runs: Default::default(),
            ladders: Default::default(),
            next: Cell::new(0),
            pacing: Cell::new(false),
            started: Instant::now(),
        });
        // the first one is the engine's
        WORKER.with(|w| {
            w.core.borrow_mut().get_or_insert_with(|| core.clone());
        });
        rt::spawn(async {
            let reads = webcodecs::reads().await;
            tracing::debug!("video: the browser decodes {reads:?}");
            READS.with(|r| r.set(reads));
        });
        Self { core }
    }

    pub fn on(&self, s: Source) -> bool {
        self.core.run(s).is_some()
    }

    /// The page asks for the camera (the one chosen), or what to show.
    pub fn start(&mut self, what: What) {
        let source = what.source();
        self.stop(source);
        let run = self.core.next.get() + 1;
        self.core.next.set(run);
        self.core.runs[source as usize].set(Some((run, false)));
        let device = match what {
            What::Camera(Some(d)) => d.id.into(),
            _ => JsValue::NULL,
        };
        let fields = [
            ("source", name(source).into()),
            ("run", run.into()),
            ("device", device),
        ];
        post_ui(&msg("video-start", &fields), &[]);
    }

    pub fn stop(&mut self, s: Source) {
        if self.core.runs[s as usize].take().is_some() {
            self.core.media.video.show(s, false);
            post_ui(&msg("video-stop", &[("source", name(s).into())]), &[]);
        }
    }

    pub fn ended(&mut self, s: Source, run: u32) -> bool {
        let current = self.core.run(s) == Some(run);
        if current {
            self.stop(s);
        }
        current
    }
}

/// The pictures go from the video worker to the page.
#[allow(dead_code)]
pub struct Decoders(pub Arc<Pictures>, pub Arc<AtomicBool>);

impl DecoderFactory for Decoders {
    fn open(&self, of: IdentityKey, source: Source) -> Box<dyn Decode> {
        Box::new(Decoding {
            who: hex(&of),
            source,
        })
    }

    fn reads(&self) -> Codecs {
        reads()
    }
}

struct Decoding {
    who: String,
    source: Source,
}

impl Decoding {
    fn post(&self, t: &str, mut fields: Vec<(&str, JsValue)>, transfer: Array) {
        fields.push(("who", self.who.as_str().into()));
        fields.push(("source", name(self.source).into()));
        WORKER.with(|w| w.post(msg(t, &fields), transfer));
    }
}

impl Decode for Decoding {
    fn frame(&mut self, f: Frame) -> bool {
        let data = Uint8Array::from(&f.data[..]);
        let buffer = data.buffer();
        let fields = vec![
            ("key", f.key.into()),
            ("codec", (f.codec as u8).into()),
            ("time", f.time_ms.into()),
            ("data", data.into()),
        ];
        self.post("frame", fields, Array::of1(&buffer));
        true
    }
}

impl Drop for Decoding {
    fn drop(&mut self) {
        self.post("gone", Vec::new(), Array::new());
    }
}

/// The page answers these before they get here.
pub fn list_cameras(_events: async_channel::Sender<Event>) {}
pub fn watch_screens(_events: async_channel::Sender<Event>) -> Option<super::Watch> {
    None
}
