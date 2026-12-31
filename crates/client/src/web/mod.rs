//! The browser runs the client core in a dedicated Web Worker
//! (`web/src/worker.ts` starts it), off the thread that renders the interface:
//! network, end-to-end crypto, storage and the media path never wait for a
//! frame to be drawn, and drawing never waits for them.
//!
//! ```text
//! page (GPUI)  --Command (postcard)-->  client worker (engine, WebTransport, IndexedDB)
//!              <--Event (postcard)---
//! page: AudioContext, microphone, AudioWorklet (Window-only APIs), set up on
//!       the worker's request; then voice worker <-> client worker directly;
//!       cameras and screens, whose pictures the video worker encodes;
//!       photos, which a worker of their own makes small
//! ```
//!
//! Messages are small JS objects `{t: <type>, ...}`; commands and events are
//! postcard bytes in a transferred `Uint8Array`.

mod audio_host;
mod log;
mod picture_worker;
pub mod remote;
mod video_host;
mod video_worker;
pub(crate) mod webcodecs;
mod worker;

pub use picture_worker::{make_aside, picture_worker_main};
pub use remote::start_remote;
pub use video_worker::video_worker_main;
pub(crate) use worker::post_ui;
pub use worker::worker_main;

use js_sys::{Object, Reflect};
use std::cell::RefCell;
use wasm_bindgen::closure::Closure;

/// A JS callback kept alive by its owner, installed once it exists.
pub(crate) type Slot<A> = RefCell<Option<Closure<dyn FnMut(A)>>>;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Worker, WorkerOptions, WorkerType};

/// Every worker of the page is this file, and is what its name says
/// (`web/src/worker.ts`).
fn start_worker(name: &str) -> anyhow::Result<Worker> {
    let options = WorkerOptions::new();
    options.set_type(WorkerType::Module);
    options.set_name(name);
    Worker::new_with_options("worker.js", &options).map_err(js_err)
}

pub(crate) fn js_err(e: JsValue) -> anyhow::Error {
    let s = e
        .dyn_ref::<js_sys::Error>()
        .map(|e| format!("{}: {}", e.name(), e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"));
    anyhow::anyhow!(s)
}

pub(crate) fn obj(fields: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in fields {
        let _ = Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o
}

/// `{t, ...fields}`
pub(crate) fn msg(t: &str, fields: &[(&str, JsValue)]) -> Object {
    let o = obj(fields);
    let _ = Reflect::set(&o, &"t".into(), &t.into());
    o
}

pub(crate) fn get(o: &JsValue, k: &str) -> JsValue {
    Reflect::get(o, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED)
}

pub(crate) fn kind(o: &JsValue) -> String {
    get(o, "t").as_string().unwrap_or_default()
}

/// postcard bytes in a fresh `Uint8Array` (to be transferred).
pub(crate) fn encode<T: serde::Serialize>(v: &T) -> Option<js_sys::Uint8Array> {
    postcard::to_allocvec(v)
        .ok()
        .map(|b| js_sys::Uint8Array::from(&b[..]))
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(v: &JsValue) -> Option<T> {
    postcard::from_bytes(&js_sys::Uint8Array::new(v).to_vec()).ok()
}
