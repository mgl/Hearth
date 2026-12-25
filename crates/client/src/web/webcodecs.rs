//! WebCodecs, bound by hand: web-sys only has it under
//! `web_sys_unstable_apis`, which the GPUI web platform cannot use.

use js_sys::{Function, Object, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use web_sys::OffscreenCanvas;

#[wasm_bindgen]
extern "C" {
    pub type VideoFrame;
    #[wasm_bindgen(constructor, catch)]
    pub fn new(picture: &JsValue, init: &Object) -> Result<VideoFrame, JsValue>;
    #[wasm_bindgen(method, catch, js_name = clone)]
    pub fn try_clone(this: &VideoFrame) -> Result<VideoFrame, JsValue>;
    #[wasm_bindgen(method)]
    pub fn close(this: &VideoFrame);
    #[wasm_bindgen(method, catch, js_name = copyTo)]
    pub fn copy_to(this: &VideoFrame, to: &Uint8Array, how: &Object) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, getter, js_name = visibleRect)]
    pub fn visible_rect(this: &VideoFrame) -> JsValue;
    #[wasm_bindgen(method, getter, js_name = displayWidth)]
    pub fn display_width(this: &VideoFrame) -> u32;
    #[wasm_bindgen(method, getter, js_name = displayHeight)]
    pub fn display_height(this: &VideoFrame) -> u32;
    /// Of a phone held sideways; not in every browser.
    #[wasm_bindgen(method, getter)]
    pub fn rotation(this: &VideoFrame) -> Option<f64>;
    #[wasm_bindgen(method, getter)]
    pub fn flip(this: &VideoFrame) -> Option<bool>;

    pub type VideoEncoder;
    #[wasm_bindgen(constructor, catch)]
    pub fn new(callbacks: &Object) -> Result<VideoEncoder, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn configure(this: &VideoEncoder, config: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn encode(this: &VideoEncoder, f: &VideoFrame, how: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, getter, js_name = encodeQueueSize)]
    pub fn queue_size(this: &VideoEncoder) -> u32;
    #[wasm_bindgen(method, getter)]
    pub fn state(this: &VideoEncoder) -> String;
    #[wasm_bindgen(method, catch)]
    pub fn close(this: &VideoEncoder) -> Result<(), JsValue>;

    pub type VideoDecoder;
    #[wasm_bindgen(constructor, catch)]
    pub fn new(callbacks: &Object) -> Result<VideoDecoder, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn configure(this: &VideoDecoder, config: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn decode(this: &VideoDecoder, chunk: &EncodedVideoChunk) -> Result<(), JsValue>;
    #[wasm_bindgen(method, getter)]
    pub fn state(this: &VideoDecoder) -> String;
    #[wasm_bindgen(method, catch)]
    pub fn close(this: &VideoDecoder) -> Result<(), JsValue>;

    pub type EncodedVideoChunk;
    #[wasm_bindgen(constructor, catch)]
    pub fn new(init: &Object) -> Result<EncodedVideoChunk, JsValue>;
    #[wasm_bindgen(method, getter, js_name = type)]
    pub fn kind(this: &EncodedVideoChunk) -> String;
    /// In microseconds.
    #[wasm_bindgen(method, getter)]
    pub fn timestamp(this: &EncodedVideoChunk) -> f64;
    #[wasm_bindgen(method, getter, js_name = byteLength)]
    pub fn byte_length(this: &EncodedVideoChunk) -> u32;
    #[wasm_bindgen(method, catch, js_name = copyTo)]
    pub fn copy_to(this: &EncodedVideoChunk, to: &Uint8Array) -> Result<(), JsValue>;

    /// A canvas to turn pictures on.
    pub type Canvas2d;
    #[wasm_bindgen(method, setter, js_name = imageSmoothingQuality)]
    pub fn set_smoothing(this: &Canvas2d, quality: &str);
    #[wasm_bindgen(method, catch, js_name = drawImage)]
    pub fn draw(
        this: &Canvas2d,
        f: &VideoFrame,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<(), JsValue>;
}

/// A picture, given back to the browser on drop: it has few of them, and a
/// camera stops when they are all taken.
pub struct Picture(VideoFrame);

impl Picture {
    /// `source` (a frame or a canvas) at `time`, in microseconds.
    pub fn new(source: &JsValue, time: f64) -> Result<Self, JsValue> {
        let init = super::obj(&[("timestamp", time.into())]);
        VideoFrame::new(source, &init).map(Self)
    }

    pub fn try_clone(&self) -> Result<Self, JsValue> {
        self.0.try_clone().map(Self)
    }
}

impl From<JsValue> for Picture {
    fn from(frame: JsValue) -> Self {
        Self(frame.unchecked_into())
    }
}

impl std::ops::Deref for Picture {
    type Target = VideoFrame;

    fn deref(&self) -> &VideoFrame {
        &self.0
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// What the browser calls with what it made, and when it cannot go on.
pub struct Callbacks {
    output: Closure<dyn FnMut(JsValue)>,
    error: Closure<dyn FnMut(JsValue)>,
}

impl Callbacks {
    pub fn new(
        output: impl FnMut(JsValue) + 'static,
        error: impl FnMut(JsValue) + 'static,
    ) -> Self {
        Self {
            output: Closure::new(output),
            error: Closure::new(error),
        }
    }

    fn object(&self) -> Object {
        let f = |c: &Closure<dyn FnMut(JsValue)>| c.as_ref().unchecked_ref::<Function>().into();
        super::obj(&[("output", f(&self.output)), ("error", f(&self.error))])
    }
}

/// Closed on drop.
pub struct Encoder(VideoEncoder);

impl Encoder {
    pub fn new(callbacks: &Callbacks) -> Result<Self, JsValue> {
        VideoEncoder::new(&callbacks.object()).map(Self)
    }
}

impl std::ops::Deref for Encoder {
    type Target = VideoEncoder;

    fn deref(&self) -> &VideoEncoder {
        &self.0
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // fails if an error closed it
        let _ = self.0.close();
    }
}

/// Closed on drop.
pub struct Decoder(VideoDecoder);

impl Decoder {
    pub fn new(callbacks: &Callbacks) -> Result<Self, JsValue> {
        VideoDecoder::new(&callbacks.object()).map(Self)
    }

    pub fn is_closed(&self) -> bool {
        self.0.state() == "closed"
    }
}

impl std::ops::Deref for Decoder {
    type Target = VideoDecoder;

    fn deref(&self) -> &VideoDecoder {
        &self.0
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}

/// `canvas`'s drawing context, without transparency.
pub fn canvas_2d(canvas: &OffscreenCanvas) -> Result<Canvas2d, JsValue> {
    let options = super::obj(&[("alpha", false.into())]);
    let get: Function = super::get(canvas, "getContext").unchecked_into();
    let context = get.call2(canvas, &"2d".into(), &options)?;
    Ok(context.unchecked_into())
}
