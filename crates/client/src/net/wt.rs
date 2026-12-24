//! Minimal binding to the browser's WebTransport API, on stable `web-sys`
//! streams only (the `web-sys` WebTransport bindings need
//! `web_sys_unstable_apis`, which breaks GPUI's web platform).

use super::link::{ByteSink, ByteSource, Link, PathStats};
use anyhow::{Result, anyhow};
use bytes::Bytes;
use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    ReadableStream, ReadableStreamDefaultReader, WritableStream, WritableStreamDefaultWriter,
};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = WebTransport)]
    type JsWebTransport;

    #[wasm_bindgen(constructor, js_class = "WebTransport", catch)]
    fn new(url: &str, options: &JsValue) -> Result<JsWebTransport, JsValue>;

    #[wasm_bindgen(method, getter)]
    fn ready(this: &JsWebTransport) -> Promise;

    #[wasm_bindgen(method, getter)]
    fn datagrams(this: &JsWebTransport) -> JsValue;

    #[wasm_bindgen(method, js_name = createBidirectionalStream)]
    fn create_bidirectional_stream(this: &JsWebTransport) -> Promise;

    #[wasm_bindgen(method, js_name = close)]
    fn close_with(this: &JsWebTransport, info: &JsValue);
}

fn js(e: JsValue) -> anyhow::Error {
    let msg = Reflect::get(&e, &"message".into())
        .ok()
        .and_then(|m| m.as_string());
    anyhow!(
        "{}",
        msg.or_else(|| e.as_string())
            .unwrap_or_else(|| format!("{e:?}"))
    )
}

fn get(o: &JsValue, k: &str) -> Result<JsValue> {
    Reflect::get(o, &JsValue::from_str(k)).map_err(js)
}

struct Inner {
    wt: JsWebTransport,
    dgram_writer: WritableStreamDefaultWriter,
    dgram_reader: ReadableStreamDefaultReader,
    /// Bytes of the datagrams the browser has not taken yet.
    waiting: Rc<Cell<usize>>,
}

/// Most time a datagram may wait in the browser's queue, ms.
const DATAGRAM_MAX_AGE_MS: f64 = 100.0;

#[derive(Clone)]
pub struct WebTransport(Rc<Inner>);

impl WebTransport {
    /// Connect to `url`; with `hashes`, accept only certificates with these
    /// SHA-256 hashes (`serverCertificateHashes`), else the Web PKI.
    pub async fn connect(url: &str, hashes: &[[u8; 32]]) -> Result<Self> {
        let opts = Object::new();
        if !hashes.is_empty() {
            let list = Array::new();
            for h in hashes {
                let e = Object::new();
                Reflect::set(&e, &"algorithm".into(), &"sha-256".into()).map_err(js)?;
                Reflect::set(&e, &"value".into(), &Uint8Array::from(h.as_slice())).map_err(js)?;
                list.push(&e);
            }
            Reflect::set(&opts, &"serverCertificateHashes".into(), &list).map_err(js)?;
        }
        Reflect::set(&opts, &"requireUnreliable".into(), &true.into()).map_err(js)?;
        Reflect::set(&opts, &"congestionControl".into(), &"low-latency".into()).map_err(js)?;
        let wt = JsWebTransport::new(url, &opts).map_err(js)?;
        JsFuture::from(wt.ready()).await.map_err(js)?;
        let d = wt.datagrams();
        // A voice packet older than this is worth less than nothing: Chromium
        // drops it from its send queue instead of letting seconds of delay
        // build up behind a congested uplink.
        let _ = Reflect::set(&d, &"outgoingMaxAge".into(), &DATAGRAM_MAX_AGE_MS.into());
        let writable: WritableStream = get(&d, "writable")?.unchecked_into();
        let readable: ReadableStream = get(&d, "readable")?.unchecked_into();
        Ok(Self(Rc::new(Inner {
            dgram_writer: writable.get_writer().map_err(js)?,
            dgram_reader: readable.get_reader().unchecked_into(),
            wt,
            waiting: Rc::default(),
        })))
    }

    pub async fn open_bi(&self) -> Result<(WtSend, WtRecv)> {
        let s = JsFuture::from(self.0.wt.create_bidirectional_stream())
            .await
            .map_err(js)?;
        let writable: WritableStream = get(&s, "writable")?.unchecked_into();
        let readable: ReadableStream = get(&s, "readable")?.unchecked_into();
        Ok((
            WtSend(writable.get_writer().map_err(js)?),
            WtRecv {
                reader: readable.get_reader().unchecked_into(),
                pending: Vec::new(),
                pos: 0,
            },
        ))
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.wt.close_with(&JsValue::UNDEFINED);
    }
}

async fn read_chunk(reader: &ReadableStreamDefaultReader) -> Result<Option<Vec<u8>>> {
    let r = JsFuture::from(reader.read()).await.map_err(js)?;
    if get(&r, "done")?.as_bool().unwrap_or(false) {
        return Ok(None);
    }
    Ok(Some(
        get(&r, "value")?.unchecked_into::<Uint8Array>().to_vec(),
    ))
}

impl Link for WebTransport {
    type Send = WtSend;
    type Recv = WtRecv;

    fn send_datagram(&self, d: Bytes) -> bool {
        // the stream's own limit is one datagram: too few for a video, which
        // voice would then find in its way. The caller has one, in bytes.
        let (waiting, len) = (self.0.waiting.clone(), d.len());
        let chunk = Uint8Array::from(d.as_ref());
        let written = self.0.dgram_writer.write_with_chunk(&chunk);
        waiting.set(waiting.get() + len);
        wasm_bindgen_futures::spawn_local(async move {
            // it fails when the session ends
            let _ = JsFuture::from(written).await;
            waiting.set(waiting.get() - len);
        });
        true
    }

    fn path(&self) -> PathStats {
        PathStats {
            queued: self.0.waiting.get(),
            ..PathStats::default()
        }
    }

    async fn recv_datagram(&self) -> Result<Bytes> {
        read_chunk(&self.0.dgram_reader)
            .await?
            .map(Bytes::from)
            .ok_or_else(|| anyhow!("session closed"))
    }

    fn close(&self, code: u32, reason: &str) {
        let info = Object::new();
        let _ = Reflect::set(&info, &"closeCode".into(), &code.into());
        let _ = Reflect::set(&info, &"reason".into(), &reason.into());
        self.0.wt.close_with(&info);
    }
}

pub struct WtSend(WritableStreamDefaultWriter);

impl ByteSink for WtSend {
    async fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        JsFuture::from(self.0.write_with_chunk(&Uint8Array::from(buf)))
            .await
            .map_err(js)?;
        Ok(())
    }
}

pub struct WtRecv {
    reader: ReadableStreamDefaultReader,
    pending: Vec<u8>,
    pos: usize,
}

impl ByteSource for WtRecv {
    async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        if self.pos >= self.pending.len() {
            match read_chunk(&self.reader).await? {
                Some(c) => {
                    self.pending = c;
                    self.pos = 0;
                }
                None => return Ok(None),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(Some(n))
    }
}
