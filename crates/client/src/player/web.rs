//! The browser plays the file in an element that is not in the page: its
//! pictures are copied to those of the interface, which is one canvas.

use super::{At, Info, Unplayable};
use crate::api::AudioDevice;
use crate::rt;
use crate::video::Picture;
use js_sys::{Function, Promise, Reflect, Uint8Array};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    Blob, CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement, ImageData, Url,
};

/// Between two looks at what plays.
const TICK: Duration = Duration::from_millis(33);
/// Shown no larger than that: copying takes time.
const LARGEST: u32 = 1920;
/// Until the interface says how much room there is.
const FIRST: (u32, u32) = (960, 960);
/// Rooms are rounded up to this.
const STEP: u32 = 32;

/// As large as the video in this room, no larger than it is.
fn resize(canvas: &HtmlCanvasElement, (w, h): (u32, u32), room: (u32, u32)) {
    let part = |room: u32, n: u32| {
        let room = room
            .div_ceil(STEP)
            .saturating_mul(STEP)
            .clamp(STEP, LARGEST);
        f64::from(room) / f64::from(n)
    };
    let part = part(room.0, w).min(part(room.1, h)).min(1.);
    let side = |n: u32| ((f64::from(n) * part) as u32).max(1);
    // to set it erases it
    if (canvas.width(), canvas.height()) != (side(w), side(h)) {
        canvas.set_width(side(w));
        canvas.set_height(side(h));
    }
}

/// The browser needs nothing.
pub fn prepare() {}

/// A file being played, until it is dropped.
pub struct Player {
    pub info: Info,
    film: Rc<Film>,
    changed: async_channel::Receiver<()>,
}

struct Film {
    video: HtmlVideoElement,
    url: String,
    canvas: Option<(HtmlCanvasElement, CanvasRenderingContext2d)>,
    picture: RefCell<Option<Picture>>,
    /// What was last told, and the time of the last picture copied.
    told: Cell<(u64, bool, bool, bool)>,
    copied: Cell<f64>,
}

impl Drop for Film {
    fn drop(&mut self) {
        let _ = self.video.pause();
        self.video.set_src("");
        let _ = Url::revoke_object_url(&self.url);
    }
}

fn broken(e: impl std::fmt::Debug) -> Unplayable {
    Unplayable::Broken(format!("{e:?}"))
}

impl Player {
    /// It plays at once, on this device or that of the system, at this volume
    /// in percent. Whether the graphics card decodes it is the browser's
    /// choice.
    pub async fn open(
        data: Arc<Vec<u8>>,
        device: Option<AudioDevice>,
        volume: u8,
        _card: bool,
    ) -> Result<Self, Unplayable> {
        let doc = web_sys::window().and_then(|w| w.document());
        let doc = doc.ok_or_else(|| broken("no document"))?;
        let make = |name| doc.create_element(name).map_err(broken);
        let video: HtmlVideoElement = make("video")?.unchecked_into();
        let parts = js_sys::Array::of1(&Uint8Array::from(&data[..]));
        let blob = Blob::new_with_u8_array_sequence(&parts).map_err(broken)?;
        let url = Url::create_object_url_with_blob(&blob).map_err(broken)?;
        video.set_src(&url);
        // on an iPhone, else over the whole screen
        let _ = video.set_attribute("playsinline", "");
        let mut film = Film {
            video,
            url,
            canvas: None,
            picture: RefCell::default(),
            told: Cell::default(),
            copied: Cell::new(-1.),
        };
        let v = &film.video;
        ready(v).await?;
        if let Some(d) = device
            && let Err(e) = set_sink(v, &d.id).await
        {
            tracing::warn!("player: {e:?}");
        }
        let size = (v.video_width(), v.video_height());
        let size = (size.0 > 0 && size.1 > 0).then_some(size);
        if let Some((w, h)) = size {
            let canvas: HtmlCanvasElement = make("canvas")?.unchecked_into();
            resize(&canvas, (w, h), FIRST);
            let options = js_sys::Object::new();
            let _ = Reflect::set(&options, &"willReadFrequently".into(), &true.into());
            let context = canvas.get_context_with_context_options("2d", &options);
            let context = context
                .map_err(broken)?
                .ok_or_else(|| broken("no canvas"))?;
            film.canvas = Some((canvas, context.unchecked_into()));
        }
        let seconds = Some(v.duration()).filter(|d| d.is_finite());
        let info = Info {
            duration_ms: (seconds.unwrap_or(0.) * 1000.) as u64,
            size,
            sound: true,
        };
        let film = Rc::new(film);
        let (tell, changed) = async_channel::bounded(1);
        let weak = Rc::downgrade(&film);
        spawn_local(async move {
            while let Some(film) = weak.upgrade() {
                if film.look() {
                    let _ = tell.try_send(());
                }
                drop(film);
                rt::sleep(TICK).await;
            }
        });
        let player = Self {
            info,
            film,
            changed,
        };
        player.set_volume(volume);
        player.play(true);
        Ok(player)
    }

    /// In percent; a browser goes no louder than 100.
    pub fn set_volume(&self, percent: u8) {
        let volume = f64::from(percent.min(100)) / 100.;
        self.film.video.set_volume(volume);
    }

    pub fn play(&self, on: bool) {
        let v = &self.film.video;
        if !on {
            let _ = v.pause();
            return;
        }
        match v.play() {
            // it says no before the user did anything on the page
            Ok(p) => spawn_local(async move {
                if let Err(e) = JsFuture::from(p).await {
                    tracing::debug!("player: {e:?}");
                }
            }),
            Err(e) => tracing::debug!("player: {e:?}"),
        }
    }

    pub fn seek(&self, ms: u64) {
        self.film.video.set_current_time(ms as f64 / 1000.);
    }

    /// The room there is for the pictures, in points of the screen: they are
    /// made no larger. Ask only when it changes.
    pub fn within(&self, room: (u32, u32)) {
        if let (Some((canvas, _)), Some(size)) = (&self.film.canvas, self.info.size) {
            resize(canvas, size, room);
            // copied again
            self.film.copied.set(-1.);
        }
    }

    pub fn at(&self) -> At {
        self.film.at()
    }

    /// The picture to show, if there is a new one.
    pub fn picture(&self) -> Option<Picture> {
        self.film.picture.take()
    }

    /// Why it stopped before the end, if it did: it plays no more.
    pub fn failed(&self) -> Option<Unplayable> {
        let e = self.film.video.error()?;
        Some(Unplayable::Broken(e.message()))
    }

    /// Told each time that something changes, until the player is dropped.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }
}

/// Wait until the browser knows what the file has, or that it cannot play it.
async fn ready(v: &HtmlVideoElement) -> Result<(), Unplayable> {
    let done = Promise::new(&mut |yes, no| {
        for (event, then) in [("loadeddata", yes), ("error", no)] {
            let _ = v.add_event_listener_with_callback(event, &then);
        }
    });
    v.load();
    JsFuture::from(done)
        .await
        .map_err(|_| Unplayable::Codec("?".into()))?;
    Ok(())
}

/// `setSinkId`, where the browser has it.
async fn set_sink(v: &HtmlVideoElement, id: &str) -> Result<(), JsValue> {
    let f = Reflect::get(v, &"setSinkId".into())?;
    let Some(f) = f.dyn_ref::<Function>() else {
        return Ok(());
    };
    JsFuture::from(Promise::from(f.call1(v, &id.into())?)).await?;
    Ok(())
}

impl Film {
    fn at(&self) -> At {
        let v = &self.video;
        At {
            ms: (v.current_time() * 1000.) as u64,
            playing: !v.paused() && !v.ended(),
            over: v.ended(),
        }
    }

    /// Copy the picture if it changed; whether there is something to tell.
    fn look(&self) -> bool {
        let at = self.at();
        let failed = self.video.error().is_some();
        let told = (at.ms / 250, at.playing, at.over, failed);
        let mut changed = self.told.replace(told) != told;
        let now = self.video.current_time();
        if let Some(canvas) = &self.canvas
            && self.video.ready_state() >= 2
            && self.copied.get() != now
        {
            self.copied.set(now);
            match self.copy(canvas) {
                Ok(p) => {
                    self.picture.replace(Some(p));
                    changed = true;
                }
                Err(e) => tracing::debug!("player: {e:?}"),
            }
        }
        changed
    }

    fn copy(
        &self,
        (canvas, context): &(HtmlCanvasElement, CanvasRenderingContext2d),
    ) -> Result<Picture, JsValue> {
        let (width, height) = (canvas.width(), canvas.height());
        let (w, h) = (f64::from(width), f64::from(height));
        context.draw_image_with_html_video_element_and_dw_and_dh(&self.video, 0., 0., w, h)?;
        let image: ImageData = context.get_image_data(0., 0., w, h)?;
        let mut bgra = image.data().0;
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        Ok(Picture {
            width,
            height,
            bgra,
        })
    }
}
