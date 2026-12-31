//! The picture worker: it makes a few images small, then ends. That takes a
//! second for the photo of a phone, during which the page would not answer,
//! nor the client worker carry a call.

use super::worker::{post_ui, scope};
use super::{Slot, decode, encode, get, js_err, msg, start_worker};
use crate::picture::Make;
use futures_channel::oneshot;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, Worker};

/// What came out of each image.
type Made = Vec<Result<Vec<u8>, String>>;

/// Entry point of the picture worker (`web/src/worker.ts`).
pub fn picture_worker_main() {
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| {
        let asked = decode::<(Make, Vec<Vec<u8>>)>(&get(&e.data(), "b"));
        let made = asked.map(|(make, images)| images.iter().map(|i| make.of(i)).collect());
        if let Some(b) = encode::<Made>(&made.unwrap_or_default()) {
            let buffer = b.buffer().into();
            post_ui(&msg("made", &[("b", b.into())]), &[buffer]);
        }
    });
    scope().set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget(); // for the worker's lifetime
}

/// Ends with what waits for it.
struct Working {
    worker: Worker,
    _on_message: Slot<MessageEvent>,
    _on_error: Slot<JsValue>,
}

impl Drop for Working {
    fn drop(&mut self) {
        self.worker.terminate();
    }
}

/// [`Make`] something of each image, away from the page.
pub async fn make_aside(make: Make, images: Vec<Vec<u8>>) -> anyhow::Result<Made> {
    let worker = start_worker("picture")?;
    let (tx, rx) = oneshot::channel::<Option<Made>>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let answer = |tx: &Rc<RefCell<Option<oneshot::Sender<_>>>>, made| {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(made);
        }
    };
    let done = tx.clone();
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
        answer(&done, decode(&get(&e.data(), "b")));
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    let on_error = Closure::<dyn FnMut(JsValue)>::new(move |_| answer(&tx, None));
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    let working = Working {
        worker,
        _on_message: RefCell::new(Some(on_message)),
        _on_error: RefCell::new(Some(on_error)),
    };
    let asked = encode(&(make, images)).unwrap_or_default();
    let post = working
        .worker
        .post_message(&msg("make", &[("b", asked.into())]));
    post.map_err(js_err)?;
    let made = rx.await.ok().flatten();
    made.ok_or_else(|| anyhow::anyhow!("the browser stopped it"))
}
