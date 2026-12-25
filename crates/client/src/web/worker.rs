//! Inside the client worker: run the core and bridge it to the page.

use super::{decode, encode, get, kind, msg};
use crate::{ClientConfig, ClientHandle, Command};
use js_sys::{Array, Uint8Array};
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};

thread_local! {
    static HANDLE: RefCell<Option<ClientHandle>> = const { RefCell::new(None) };
    /// Commands that arrived before the core was up.
    static QUEUED: RefCell<Vec<Command>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

/// Post to the page, transferring `transfer` (buffers, ports).
pub(crate) fn post_ui(m: &JsValue, transfer: &[JsValue]) {
    let r = if transfer.is_empty() {
        scope().post_message(m)
    } else {
        let t = Array::new();
        for v in transfer {
            t.push(v);
        }
        scope().post_message_with_transfer(m, &t)
    };
    if let Err(e) = r {
        tracing::warn!("client worker -> page: {:?}", e);
    }
}

/// Entry point of the client worker (`web/src/worker.ts`).
pub fn worker_main() {
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| on_page(e.data()));
    scope().set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget(); // for the worker's lifetime
}

fn with_handle(f: impl FnOnce(&ClientHandle)) -> bool {
    HANDLE.with(|h| h.borrow().as_ref().map(f).is_some())
}

fn on_page(data: JsValue) {
    match kind(&data).as_str() {
        "start" => {
            super::log::init("client", get(&data, "debug").as_bool().unwrap_or(false));
            let Some(cfg) = decode::<ClientConfig>(&get(&data, "cfg")) else {
                post_ui(
                    &msg("start-error", &[("message", "bad config".into())]),
                    &[],
                );
                return;
            };
            wasm_bindgen_futures::spawn_local(start(cfg));
        }
        "cmd" => {
            let Some(c) = decode::<Command>(&get(&data, "b")) else {
                tracing::warn!("client worker: undecodable command");
                return;
            };
            if let Err(c) = send(c) {
                QUEUED.with(|q| q.borrow_mut().push(c));
            }
        }
        "reconnect" => {
            with_handle(ClientHandle::reconnect_now);
        }
        "audio-port" | "audio-error" => crate::audio::on_page(&data),
        "video-port" | "video-shown" | "video-ended" => crate::video::platform::on_page(&data),
        other => tracing::warn!("client worker: unknown message {other:?}"),
    }
}

fn send(c: Command) -> Result<(), Command> {
    let mut c = Some(c);
    if with_handle(|h| h.send(c.take().unwrap())) {
        Ok(())
    } else {
        Err(c.unwrap())
    }
}

async fn start(cfg: ClientConfig) {
    match crate::start_web(cfg).await {
        Ok(h) => {
            post_ui(
                &msg("started", &[("me", Uint8Array::from(&h.me[..]).into())]),
                &[],
            );
            let events = h.events.clone();
            HANDLE.with(|slot| *slot.borrow_mut() = Some(h));
            for c in QUEUED.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                let _ = send(c);
            }
            while let Ok(e) = events.recv().await {
                if let Some(b) = encode(&e) {
                    let buf: JsValue = b.buffer().into();
                    post_ui(&msg("ev", &[("b", b.into())]), &[buf]);
                }
            }
        }
        Err(e) => post_ui(
            &msg("start-error", &[("message", format!("{e:#}").into())]),
            &[],
        ),
    }
}
