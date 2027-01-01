//! WebCodecs, bound by hand: web-sys only has it under
//! `web_sys_unstable_apis`, which the GPUI web platform cannot use.

use hearth_video::codecs::Means;
use hearth_video::{Codec, Codecs};
use js_sys::{Function, Object, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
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
    /// What the picture takes in memory, more than what shows of it.
    #[wasm_bindgen(method, getter, js_name = codedWidth)]
    pub fn coded_width(this: &VideoFrame) -> u32;
    #[wasm_bindgen(method, getter, js_name = codedHeight)]
    pub fn coded_height(this: &VideoFrame) -> u32;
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
    #[wasm_bindgen(static_method_of = VideoEncoder, catch, js_name = isConfigSupported)]
    fn supports(config: &Object) -> Result<Promise, JsValue>;

    pub type VideoDecoder;
    #[wasm_bindgen(constructor, catch)]
    pub fn new(callbacks: &Object) -> Result<VideoDecoder, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn configure(this: &VideoDecoder, config: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn decode(this: &VideoDecoder, chunk: &EncodedVideoChunk) -> Result<(), JsValue>;
    /// Frames given and not decoded yet.
    #[wasm_bindgen(method, getter, js_name = decodeQueueSize)]
    pub fn queue_size(this: &VideoDecoder) -> u32;
    #[wasm_bindgen(method, getter)]
    pub fn state(this: &VideoDecoder) -> String;
    #[wasm_bindgen(method, catch)]
    pub fn close(this: &VideoDecoder) -> Result<(), JsValue>;
    #[wasm_bindgen(static_method_of = VideoDecoder, catch, js_name = isConfigSupported)]
    fn supports(config: &Object) -> Result<Promise, JsValue>;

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
    #[wasm_bindgen(method, catch, js_name = getImageData)]
    pub fn pixels(
        this: &Canvas2d,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<web_sys::ImageData, JsValue>;
}

/// Of 8 bits, up to 4096 × 2304.
fn codec_name(c: Codec) -> &'static str {
    match c {
        Codec::Av1 => "av01.0.12M.08",
        Codec::Hevc => "hev1.1.6.L153.B0",
        Codec::H264 => "avc1.640033",
    }
}

/// How to decode it. H.264 and HEVC have start codes, for lack of a
/// description.
pub fn decoder_config(c: Codec) -> Object {
    super::obj(&[
        ("codec", codec_name(c).into()),
        ("optimizeForLatency", true.into()),
    ])
}

/// How to encode it, on the card if there is a choice. `hint`: what the
/// pictures are.
pub fn encoder_config(
    (c, card): (Codec, bool),
    size: (u32, u32),
    (fps, bps): (u32, u32),
    hint: &str,
) -> Object {
    let place = if card {
        "prefer-hardware"
    } else {
        "no-preference"
    };
    let mut fields = vec![
        ("codec", codec_name(c).into()),
        ("width", size.0.into()),
        ("height", size.1.into()),
        ("bitrate", bps.into()),
        ("framerate", fps.into()),
        ("latencyMode", "realtime".into()),
        ("contentHint", hint.into()),
        ("hardwareAcceleration", place.into()),
    ];
    let start_codes = super::obj(&[("format", "annexb".into())]);
    match c {
        Codec::Av1 => {}
        Codec::Hevc => fields.push(("hevc", start_codes.into())),
        Codec::H264 => fields.push(("avc", start_codes.into())),
    }
    super::obj(&fields)
}

/// The answer to `isConfigSupported`; a browser that lacks it has none.
async fn supported(answer: Result<Promise, JsValue>) -> bool {
    let Ok(answer) = answer else { return false };
    let answer = JsFuture::from(answer).await;
    answer.is_ok_and(|a| super::get(&a, "supported").is_truthy())
}

/// The codecs that the browser decodes.
pub async fn reads() -> Codecs {
    let mut all = Vec::new();
    for c in Codec::ALL {
        if supported(VideoDecoder::supports(&decoder_config(c))).await {
            all.push(c);
        }
    }
    all.into_iter().collect()
}

/// The codecs that the browser encodes, with the card and at all.
pub async fn means() -> Means {
    let [mut card, mut any] = [Vec::new(), Vec::new()];
    for c in Codec::ALL {
        for (on_card, all) in [(true, &mut card), (false, &mut any)] {
            let config = encoder_config((c, on_card), (1280, 720), (30, 1_500_000), "motion");
            if supported(VideoEncoder::supports(&config)).await {
                all.push(c);
            }
        }
    }
    Means {
        card: card.into_iter().collect(),
        processor: any.into_iter().collect(),
    }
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
