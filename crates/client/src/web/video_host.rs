//! On the page, for the client worker: opens cameras and screens, and hands
//! their pictures to the video worker ([`super::video_worker`]), whose own go
//! to the interface.

use super::{Slot, get, js_err, kind, msg, obj, start_worker};
use crate::api::AudioDevice;
use crate::video::platform::{name, source, unhex};
use crate::video::{Picture, Pictures};
use anyhow::{Result, anyhow};
use hearth_video::Source;
use hearth_video::ladder::largest;
use js_sys::{Array, Function, Reflect, Uint8Array};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    MediaDevices, MediaStream, MediaStreamConstraints, MediaStreamTrack, MessageChannel,
    MessageEvent, Worker,
};

pub(super) struct VideoHost {
    /// The client worker.
    client: Worker,
    pub pictures: Arc<Pictures>,
    worker: RefCell<Option<Worker>>,
    live: RefCell<HashMap<Source, Live>>,
    _on_message: Slot<MessageEvent>,
    _on_error: Slot<JsValue>,
}

/// A camera or a screen being captured, released on drop.
struct Live {
    run: u32,
    stream: Option<MediaStream>,
    on_ended: Option<Closure<dyn FnMut()>>,
    /// Pictures taken from here, where the browser has no stream of them.
    taking: Option<gloo_timers::callback::Interval>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.taking.take();
        if let (Some(t), Some(_)) = (self.stream.as_ref().and_then(track), &self.on_ended) {
            t.set_onended(None);
        }
        super::audio_host::stop_tracks(self.stream.as_ref());
    }
}

fn track(s: &MediaStream) -> Option<MediaStreamTrack> {
    s.get_video_tracks().get(0).dyn_into().ok()
}

/// `new <class>(arg)`, for what web-sys only has under
/// `web_sys_unstable_apis`. `None` if the browser does not have it.
fn construct(class: &str, args: &Array) -> Option<Result<JsValue, JsValue>> {
    let class = get(&js_sys::global(), class).dyn_into::<Function>().ok()?;
    Some(Reflect::construct(&class, args))
}

fn devices() -> Result<MediaDevices> {
    let window = web_sys::window().ok_or_else(|| anyhow!("no window"))?;
    window.navigator().media_devices().map_err(js_err)
}

impl VideoHost {
    pub fn new(client: Worker) -> Rc<Self> {
        Rc::new(Self {
            client,
            pictures: Arc::default(),
            worker: RefCell::default(),
            live: RefCell::default(),
            _on_message: RefCell::default(),
            _on_error: RefCell::default(),
        })
    }

    /// A message from the client worker: `video-worker`, `video-start` or
    /// `video-stop`.
    pub fn on_client(self: &Rc<Self>, m: &JsValue) {
        let this = self.clone();
        match (kind(m).as_str(), source(m)) {
            ("video-worker", _) => {
                if let Err(e) = self.worker() {
                    tracing::warn!("video worker: {e:#}");
                }
            }
            ("video-start", Some(s)) => {
                let run = get(m, "run").as_f64().unwrap_or(0.0) as u32;
                let device = get(m, "device").as_string();
                let starting = Live {
                    run,
                    stream: None,
                    on_ended: None,
                    taking: None,
                };
                self.live.borrow_mut().insert(s, starting);
                wasm_bindgen_futures::spawn_local(async move {
                    if let Err(e) = this.start(s, run, device).await {
                        this.ended(s, run, e);
                    }
                });
            }
            (_, Some(s)) => {
                self.live.borrow_mut().remove(&s);
                if let Some(w) = &*self.worker.borrow() {
                    let _ = w.post_message(&msg("stop", &[("source", name(s).into())]));
                }
            }
            _ => {}
        }
    }

    /// `why`: `None` when that is what the user wanted.
    fn ended(&self, s: Source, run: u32, why: Option<String>) {
        let mut fields = vec![("source", name(s).into()), ("run", run.into())];
        if let Some(w) = why {
            fields.push(("message", w.into()));
        }
        let _ = self.client.post_message(&msg("video-ended", &fields));
    }

    /// The video worker, started when first needed.
    fn worker(self: &Rc<Self>) -> Result<Worker> {
        if let Some(w) = &*self.worker.borrow() {
            return Ok(w.clone());
        }
        let worker = start_worker("video")?;
        let pictures = self.pictures.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let m = e.data();
            let who = get(&m, "who").as_string().and_then(|w| unhex(&w));
            let size = |k| get(&m, k).as_f64().unwrap_or(0.0) as u32;
            let Some(s) = source(&m) else { return };
            let p = Picture {
                width: size("width"),
                height: size("height"),
                bgra: Uint8Array::new(&get(&m, "data")).to_vec(),
            };
            pictures.put((who, s), p);
        });
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        *self._on_message.borrow_mut() = Some(on_message);
        let weak = Rc::downgrade(self);
        let on_error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            let m = get(&e, "message").as_string().unwrap_or_default();
            let m = format!("video worker: {m}");
            tracing::error!("{m}");
            if let Some(this) = weak.upgrade() {
                for (s, live) in this.live.take() {
                    this.ended(s, live.run, Some(m.clone()));
                }
            }
        });
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        *self._on_error.borrow_mut() = Some(on_error);
        let channel = MessageChannel::new().map_err(js_err)?;
        let debug = ::log::max_level() >= ::log::LevelFilter::Debug;
        let (theirs, ours) = (channel.port1(), channel.port2());
        worker
            .post_message_with_transfer(
                &msg(
                    "init",
                    &[("client", theirs.clone().into()), ("debug", debug.into())],
                ),
                &Array::of1(&theirs),
            )
            .map_err(js_err)?;
        (self.client)
            .post_message_with_transfer(
                &msg("video-port", &[("port", ours.clone().into())]),
                &Array::of1(&ours),
            )
            .map_err(js_err)?;
        *self.worker.borrow_mut() = Some(worker.clone());
        Ok(worker)
    }

    async fn start(
        self: &Rc<Self>,
        s: Source,
        run: u32,
        device: Option<String>,
    ) -> Result<(), Option<String>> {
        let failed = |e: anyhow::Error| Some(e.to_string());
        for class in ["VideoEncoder", "VideoFrame"] {
            if get(&js_sys::global(), class).is_undefined() {
                return Err(Some("this browser cannot encode video.".into()));
            }
        }
        let stream = match s {
            Source::Camera => open_camera(device).await.map_err(failed)?,
            Source::Screen => match open_screen().await.map_err(failed)? {
                Some(s) => s,
                None => return Err(None),
            },
        };
        let Some(track) = track(&stream) else {
            return Err(Some("there is no picture.".into()));
        };
        let mut live = self.live.borrow_mut();
        let Some(live) = live.get_mut(&s).filter(|l| l.run == run) else {
            super::audio_host::stop_tracks(Some(&stream));
            return Ok(()); // no longer wanted
        };
        let on_ended = {
            let this = self.clone();
            Closure::<dyn FnMut()>::new(move || {
                // for a screen, the browser's own button to stop
                let why = (s == Source::Camera).then(|| "the camera stopped.".to_string());
                this.ended(s, run, why);
            })
        };
        track.set_onended(Some(on_ended.as_ref().unchecked_ref()));
        live.on_ended = Some(on_ended);
        live.stream = Some(stream.clone());

        let worker = self.worker().map_err(failed)?;
        let fields = |stream: JsValue| {
            let source = ("source", name(s).into());
            msg(
                "capture",
                &[source, ("run", run.into()), ("stream", stream)],
            )
        };
        let options = Array::of1(&obj(&[("track", track.into())]));
        match construct("MediaStreamTrackProcessor", &options) {
            Some(p) => {
                let readable = get(&p.map_err(|e| failed(js_err(e)))?, "readable");
                worker
                    .post_message_with_transfer(&fields(readable.clone()), &Array::of1(&readable))
                    .map_err(|e| failed(js_err(e)))?;
            }
            None => {
                let _ = worker.post_message(&fields(JsValue::NULL));
                let taking = take_pictures(s, &stream, worker).map_err(failed)?;
                live.taking = Some(taking);
            }
        }
        let shown = [("source", name(s).into()), ("run", run.into())];
        let _ = self.client.post_message(&msg("video-shown", &shown));
        Ok(())
    }
}

/// Plays the stream in an element that is not shown, and takes its pictures.
fn take_pictures(
    s: Source,
    stream: &MediaStream,
    worker: Worker,
) -> Result<gloo_timers::callback::Interval> {
    let document = get(&js_sys::global(), "document");
    let create: Function = get(&document, "createElement").unchecked_into();
    let video = create.call1(&document, &"video".into()).map_err(js_err)?;
    for (k, v) in [
        ("muted", true.into()),
        ("playsInline", true.into()),
        ("srcObject", stream.clone().into()),
    ] {
        let _ = Reflect::set(&video, &k.into(), &v);
    }
    let play: Function = get(&video, "play").unchecked_into();
    let _ = play.call0(&video);
    let every = 1000 / largest(s).fps;
    let mut time = 0.0;
    Ok(gloo_timers::callback::Interval::new(every, move || {
        time += every as f64 * 1000.0;
        let args = Array::of2(&video, &obj(&[("timestamp", time.into())]));
        // fails until the element has a first picture
        if let Some(Ok(frame)) = construct("VideoFrame", &args) {
            let fields = [("source", name(s).into()), ("frame", frame.clone())];
            let _ =
                worker.post_message_with_transfer(&msg("picture", &fields), &Array::of1(&frame));
        }
    }))
}

fn wanted(s: Source) -> js_sys::Object {
    let f = largest(s);
    let ideal = |n: u32| JsValue::from(obj(&[("ideal", n.into())]));
    match s {
        Source::Camera => obj(&[
            ("width", ideal(f.width)),
            ("height", ideal(f.height)),
            ("frameRate", ideal(f.fps)),
        ]),
        // as large as it is: it is scaled when that is too much
        Source::Screen => obj(&[("frameRate", ideal(f.fps))]),
    }
}

/// Camera `device` (a `deviceId`), or another one if it is not there.
async fn open_camera(device: Option<String>) -> Result<MediaStream> {
    let video = wanted(Source::Camera);
    if let Some(id) = device {
        let _ = Reflect::set(&video, &"deviceId".into(), &obj(&[("ideal", id.into())]));
    }
    let constraints = MediaStreamConstraints::new();
    constraints.set_video(&video);
    let p = devices()?
        .get_user_media_with_constraints(&constraints)
        .map_err(js_err)?;
    let s = JsFuture::from(p).await.map_err(js_err)?;
    s.dyn_into()
        .map_err(|_| anyhow!("getUserMedia returned no stream"))
}

/// What the user picks in the browser's dialog, `None` if nothing.
async fn open_screen() -> Result<Option<MediaStream>> {
    let devices = devices()?;
    let Ok(ask) = get(&devices, "getDisplayMedia").dyn_into::<Function>() else {
        return Err(anyhow!("this browser cannot share the screen."));
    };
    let options = obj(&[
        ("video", wanted(Source::Screen).into()),
        ("audio", false.into()),
    ]);
    let p = ask.call1(&devices, &options).map_err(js_err)?;
    match JsFuture::from(js_sys::Promise::from(p)).await {
        Ok(s) => {
            (s.dyn_into().map(Some)).map_err(|_| anyhow!("getDisplayMedia returned no stream"))
        }
        Err(e) if get(&e, "name").as_string().as_deref() == Some("NotAllowedError") => Ok(None),
        Err(e) => Err(js_err(e)),
    }
}

/// Cameras, named once the page may use one (which is not asked here).
pub(super) async fn list_cameras() -> Result<Vec<AudioDevice>> {
    let list = JsFuture::from(devices()?.enumerate_devices().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let mut cameras = Vec::new();
    for d in Array::from(&list).iter() {
        let text = |k| get(&d, k).as_string().unwrap_or_default();
        let (id, label) = (text("deviceId"), text("label"));
        if text("kind") != "videoinput" || id.is_empty() {
            continue;
        }
        let name = match label.is_empty() {
            true => format!("Camera {}", cameras.len() + 1),
            false => label,
        };
        cameras.push(AudioDevice { id, name });
    }
    Ok(cameras)
}
