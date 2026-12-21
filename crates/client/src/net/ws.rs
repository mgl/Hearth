//! The browser's fallback when UDP is blocked: a WebSocket to the relay's
//! TCP port, carrying the records of the desktop TLS/TCP fallback
//! (`[kind u8][len u16 BE][payload]`, see `hearth_proto::tcp`) as a byte
//! stream. It needs a certificate the browser trusts (Web PKI): WebSockets
//! cannot pin one.

use super::link::{ByteSink, ByteSource, Link, PathStats};
use crate::rt;
use anyhow::{Result, anyhow, bail};
use bytes::Bytes;
use hearth_proto::record;
use js_sys::{ArrayBuffer, Uint8Array};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot};
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, MessageEvent, WebSocket};

/// Received datagrams not yet taken: more are dropped, as on QUIC.
const INCOMING: usize = 256;
/// Bytes the browser may hold unsent before datagrams are dropped: about
/// 0.4 s of audio at the lowest rate, so voice is not queued behind a
/// congested path (as `KERNEL_UNSENT` on the desktop).
const UNSENT: u32 = 2048;
/// Without a record from the relay this long, the session is gone (we ping
/// every 10 s; a WebSocket can stay open long after its path died).
const IDLE: Duration = Duration::from_secs(30);

struct Inner {
    ws: WebSocket,
    datagrams: Mutex<mpsc::Receiver<Bytes>>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_open: Closure<dyn FnMut()>,
    _on_close: Closure<dyn FnMut()>,
}

/// Where received records go, until the socket closes: dropping the
/// senders ends the control stream and the datagrams.
type Sinks = Rc<RefCell<Option<(mpsc::UnboundedSender<Vec<u8>>, mpsc::Sender<Bytes>)>>>;

#[derive(Clone)]
pub struct WsLink(Rc<Inner>);

impl WsLink {
    /// Connect to `url` (`wss://…`); the control stream comes with it.
    pub async fn connect(url: &str) -> Result<(Self, WsSend, WsRecv)> {
        let ws = WebSocket::new(url).map_err(|e| anyhow!("websocket: {e:?}"))?;
        ws.set_binary_type(BinaryType::Arraybuffer);
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        let (dgram_tx, dgram_rx) = mpsc::channel(INCOMING);
        let sinks: Sinks = Rc::new(RefCell::new(Some((control_tx, dgram_tx))));
        let (open_tx, open_rx) = oneshot::channel();
        let opened = Rc::new(RefCell::new(Some(open_tx)));
        fn settle(opened: &RefCell<Option<oneshot::Sender<()>>>) {
            if let Some(tx) = opened.borrow_mut().take() {
                let _ = tx.send(());
            }
        }
        let mut parser = record::Parser::default();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
            let sinks = sinks.clone();
            move |e: MessageEvent| {
                let Ok(buf) = e.data().dyn_into::<ArrayBuffer>() else {
                    return;
                };
                parser.push(&Uint8Array::new(&buf).to_vec());
                for (kind, payload) in parser.by_ref() {
                    let mut sinks = sinks.borrow_mut();
                    let Some((control, datagrams)) = sinks.as_ref() else {
                        return;
                    };
                    match kind {
                        record::CONTROL => {
                            let _ = control.send(payload);
                        }
                        // dropped when the application falls behind
                        record::DATAGRAM => {
                            let _ = datagrams.try_send(Bytes::from(payload));
                        }
                        // a close, or a kind this version does not know
                        _ => *sinks = None,
                    }
                }
            }
        });
        let on_open = Closure::<dyn FnMut()>::new({
            let opened = opened.clone();
            move || settle(&opened)
        });
        let on_close = Closure::<dyn FnMut()>::new(move || {
            *sinks.borrow_mut() = None;
            settle(&opened);
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        let link = Self(Rc::new(Inner {
            ws,
            datagrams: Mutex::new(dgram_rx),
            _on_message: on_message,
            _on_open: on_open,
            _on_close: on_close,
        }));
        let _ = open_rx.await;
        if link.0.ws.ready_state() != WebSocket::OPEN {
            bail!("websocket: connection failed");
        }
        let send = WsSend(link.clone());
        let recv = WsRecv {
            rx: control_rx,
            pending: Vec::new(),
            pos: 0,
        };
        Ok((link, send, recv))
    }

    fn send(&self, kind: u8, payload: &[u8]) -> Result<()> {
        let mut r = Vec::with_capacity(record::HEADER + payload.len());
        for chunk in payload.chunks(record::MAX) {
            record::encode(kind, chunk, &mut r);
        }
        self.0
            .ws
            .send_with_u8_array(&r)
            .map_err(|e| anyhow!("websocket: {e:?}"))
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.ws.set_onmessage(None);
        self.ws.set_onopen(None);
        self.ws.set_onclose(None);
        let _ = self.ws.close();
    }
}

impl Link for WsLink {
    type Send = WsSend;
    type Recv = WsRecv;

    fn send_datagram(&self, d: Bytes) -> bool {
        d.len() <= record::MAX
            && self.0.ws.buffered_amount() <= UNSENT
            && self.send(record::DATAGRAM, &d).is_ok()
    }

    async fn recv_datagram(&self) -> Result<Bytes> {
        self.0
            .datagrams
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| anyhow!("session closed"))
    }

    fn close(&self, code: u32, reason: &str) {
        let mut p = code.to_be_bytes().to_vec();
        p.extend_from_slice(reason.as_bytes());
        let _ = self.send(record::CLOSE, &p);
        let _ = self.0.ws.close();
    }

    fn over_tcp(&self) -> bool {
        true
    }

    fn path(&self) -> PathStats {
        PathStats {
            queued: self.0.ws.buffered_amount() as usize,
            ..PathStats::default()
        }
    }
}

pub struct WsSend(WsLink);

impl ByteSink for WsSend {
    async fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        self.0.send(record::CONTROL, buf)
    }
}

pub struct WsRecv {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl ByteSource for WsRecv {
    async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        while self.pos >= self.pending.len() {
            match rt::timeout(IDLE, self.rx.recv()).await {
                Ok(Some(c)) => {
                    self.pending = c;
                    self.pos = 0;
                }
                Ok(None) => return Ok(None),
                Err(_) => bail!("websocket: nothing from the relay in {IDLE:?}"),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(Some(n))
    }
}
