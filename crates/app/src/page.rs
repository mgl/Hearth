//! What the page has to do with its browser, on a phone above all: "back"
//! goes back inside the app, and the page is told when it shows again.

use crate::steps::{Move, Steps};
use async_channel::{Receiver, Sender};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

/// What the browser says.
pub enum Said {
    /// Leave the topmost of what [`set_depth`] counted.
    Back,
    /// The page shows again, or the network is back.
    Shown,
}

/// Whether a finger is what points.
pub fn on_touch_screen() -> bool {
    thread_local!(static TOUCH: bool = web_sys::window()
        .and_then(|w| w.match_media("(pointer: coarse)").ok()?)
        .is_some_and(|m| m.matches()));
    TOUCH.with(|t| *t)
}

/// Whether this browser can share a screen.
pub fn shares_screen() -> bool {
    let devices = web_sys::window().and_then(|w| w.navigator().media_devices().ok());
    devices.is_some_and(|d| js_sys::Reflect::has(&d, &"getDisplayMedia".into()).unwrap_or(false))
}

thread_local!(static STEPS: RefCell<Steps> = RefCell::default());

/// How many times "back" stays in the app.
pub fn set_depth(depth: u32) {
    STEPS.with_borrow_mut(|s| s.wanted = depth);
    follow();
}

fn follow() {
    let Some(history) = web_sys::window().and_then(|w| w.history().ok()) else {
        return;
    };
    let done = match STEPS.with_borrow_mut(Steps::follow) {
        Move::Stay => Ok(()),
        Move::Add(entries) => entries
            .into_iter()
            .try_for_each(|n| history.push_state(&n.into(), "")),
        Move::Leave(n) => history.go_with_delta(-(n as i32)),
    };
    if let Err(e) = done {
        tracing::warn!("history: {e:?}");
    }
}

fn shown_step(state: &JsValue) -> u32 {
    state.as_f64().unwrap_or_default() as u32
}

/// Hear the browser, for as long as the page lives.
pub fn listen() -> Receiver<Said> {
    let (tx, rx) = async_channel::unbounded();
    let Some(window) = web_sys::window() else {
        return rx;
    };
    // a page loaded again keeps its entries
    if let Ok(state) = window.history().and_then(|h| h.state()) {
        STEPS.with_borrow_mut(|s| s.at = shown_step(&state));
    }
    let back = tx.clone();
    on(&window, "popstate", move |e: web_sys::PopStateEvent| {
        if STEPS.with_borrow_mut(|s| s.arrive(shown_step(&e.state()))) {
            let _ = back.try_send(Said::Back);
        } else {
            follow();
        }
    });
    let shown = move |tx: &Sender<Said>| drop(tx.try_send(Said::Shown));
    let online = tx.clone();
    on(&window, "online", move |_: web_sys::Event| shown(&online));
    if let Some(page) = window.document() {
        let seen = page.clone();
        on(&page, "visibilitychange", move |_: web_sys::Event| {
            if seen.visibility_state() == web_sys::VisibilityState::Visible {
                shown(&tx);
            }
        });
    }
    rx
}

pub fn on<E: wasm_bindgen::convert::FromWasmAbi + 'static>(
    target: &web_sys::EventTarget,
    event: &str,
    f: impl FnMut(E) + 'static,
) {
    let f = Closure::<dyn FnMut(E)>::new(f).into_js_value();
    let _ = target.add_event_listener_with_callback(event, f.unchecked_ref());
}
