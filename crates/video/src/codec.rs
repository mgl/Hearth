//! AV1: free of royalties, and made for screens as much as for cameras.
//! libaom encodes, in its real-time mode; rav1d decodes, since what comes
//! from others is better read by Rust.

#![expect(unsafe_code, reason = "calls libaom and rav1d")]

use crate::Source;
use crate::picture::{Colors, I420, Planes};
use libaom_sys as aom;
use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dLogger, Dav1dSettings};
use rav1d::include::dav1d::headers::{DAV1D_MC_BT470BG, DAV1D_MC_BT601, DAV1D_PIXEL_LAYOUT_I420};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib as dav1d;
use std::ffi::CString;
use std::mem::MaybeUninit;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null};

/// Largest picture decoded: 4K, and then some for other proportions.
pub(crate) const MAX_PIXELS: u32 = 4096 * 2304;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub source: Source,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bps: u32,
}

pub struct Encoder {
    ctx: Box<aom::aom_codec_ctx_t>,
    cfg: aom::aom_codec_enc_cfg_t,
    at: i64,
}

// SAFETY: the context is only used through `&mut self`, and libaom does not
// tie it to a thread.
unsafe impl Send for Encoder {}

fn check(what: &str, r: aom::aom_codec_err_t) -> Result<(), String> {
    if r == aom::AOM_CODEC_OK {
        Ok(())
    } else {
        Err(format!("AV1 encoder: {what}: error {r}"))
    }
}

impl Encoder {
    pub fn new(c: Config) -> Result<Self, String> {
        let screen = c.source == Source::Screen;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = (cores / 2).clamp(1, 4);
        // SAFETY: the interface is static, and `cfg` is filled by libaom
        // before it is read.
        let (iface, mut cfg) = unsafe {
            let iface = aom::aom_codec_av1_cx();
            let mut cfg = MaybeUninit::zeroed();
            let r =
                aom::aom_codec_enc_config_default(iface, cfg.as_mut_ptr(), aom::AOM_USAGE_REALTIME);
            check("defaults", r)?;
            (iface, cfg.assume_init())
        };
        (cfg.g_w, cfg.g_h) = (c.width, c.height);
        cfg.g_threads = threads as u32;
        (cfg.g_timebase.num, cfg.g_timebase.den) = (1, c.fps as i32);
        cfg.g_lag_in_frames = 0;
        cfg.kf_mode = aom::AOM_KF_DISABLED;
        cfg.rc_end_usage = aom::AOM_CBR;
        cfg.rc_target_bitrate = c.bps / 1000;
        (cfg.rc_min_quantizer, cfg.rc_max_quantizer) = (10, 56);
        (cfg.rc_undershoot_pct, cfg.rc_overshoot_pct) = (50, 50);
        (cfg.rc_buf_initial_sz, cfg.rc_buf_optimal_sz, cfg.rc_buf_sz) = (600, 600, 1000);
        let mut ctx: Box<aom::aom_codec_ctx_t> =
            // SAFETY: a plain C structure, all zero before its initialization.
            unsafe { Box::new(MaybeUninit::zeroed().assume_init()) };
        // SAFETY: valid pointers, which libaom does not keep but for `ctx`,
        // boxed so that it does not move.
        let r = unsafe {
            let abi = aom::AOM_ENCODER_ABI_VERSION as i32;
            aom::aom_codec_enc_init_ver(&mut *ctx, iface, &cfg, 0, abi)
        };
        check("start", r)?;
        let mut e = Self { ctx, cfg, at: 0 };
        // what WebRTC sets for calls: only the tools that are worth their
        // time; and the colors of `picture`
        let columns = if threads > 1 && c.width >= 640 {
            "1"
        } else {
            "0"
        };
        for (name, value) in [
            ("cpu-used", "10"),
            ("tune-content", if screen { "screen" } else { "default" }),
            ("enable-palette", if screen { "1" } else { "0" }),
            ("aq-mode", if screen { "0" } else { "3" }),
            ("tile-columns", columns),
            ("row-mt", "1"),
            ("max-intra-rate", "300"),
            ("cdf-update-mode", "1"),
            ("coeff-cost-upd-freq", "3"),
            ("mode-cost-upd-freq", "3"),
            ("mv-cost-upd-freq", "3"),
            ("deltaq-mode", "0"),
            ("enable-order-hint", "0"),
            ("enable-obmc", "0"),
            ("enable-global-motion", "0"),
            ("enable-warped-motion", "0"),
            ("enable-ref-frame-mvs", "0"),
            ("enable-cfl-intra", "0"),
            ("enable-smooth-intra", "0"),
            ("enable-angle-delta", "0"),
            ("enable-filter-intra", "0"),
            ("enable-tx64", "0"),
            ("color-primaries", "bt709"),
            ("transfer-characteristics", "bt709"),
            ("matrix-coefficients", "bt709"),
        ] {
            let (n, v) = (CString::new(name).unwrap(), CString::new(value).unwrap());
            // SAFETY: the context is initialized, and the strings end with 0.
            let r = unsafe { aom::aom_codec_set_option(&mut *e.ctx, n.as_ptr(), v.as_ptr()) };
            check(name, r)?;
        }
        Ok(e)
    }

    /// Change the bit rate, from the next frame on.
    pub fn set_rate(&mut self, bps: u32) {
        let kbps = bps / 1000;
        if self.cfg.rc_target_bitrate == kbps {
            return;
        }
        self.cfg.rc_target_bitrate = kbps;
        // SAFETY: both were initialized by `new`. Refused, it changes nothing.
        unsafe { aom::aom_codec_enc_config_set(&mut *self.ctx, &self.cfg) };
    }

    /// One frame; whether it is a key frame, which `key` asks for. `None`
    /// if the encoder skipped it.
    pub fn encode(&mut self, p: &I420, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        assert_eq!((p.width, p.height), (self.cfg.g_w, self.cfg.g_h));
        let (w, h) = (p.width as usize, p.height as usize);
        assert!(p.y.len() >= w * h && p.u.len() >= w * h / 4 && p.v.len() >= w * h / 4);
        let mut out = Vec::new();
        let mut is_key = false;
        // SAFETY: the planes are as large as the image says (just checked)
        // and only read, for as long as `aom_codec_encode` runs. Packets are
        // read before the next call to libaom, which owns them.
        unsafe {
            let mut img: aom::aom_image_t = MaybeUninit::zeroed().assume_init();
            let fmt = aom::AOM_IMG_FMT_I420;
            let data = p.y.as_ptr().cast_mut();
            if aom::aom_img_wrap(&mut img, fmt, p.width, p.height, 1, data).is_null() {
                return Err("AV1 encoder: picture".into());
            }
            img.planes = [data, p.u.as_ptr().cast_mut(), p.v.as_ptr().cast_mut()];
            img.stride = [w as i32, w as i32 / 2, w as i32 / 2];
            let flags = if key {
                i64::from(aom::AOM_EFLAG_FORCE_KF)
            } else {
                0
            };
            let r = aom::aom_codec_encode(&mut *self.ctx, &img, self.at, 1, flags as _);
            self.at += 1;
            check("frame", r)?;
            let mut iter = null();
            loop {
                let pkt = aom::aom_codec_get_cx_data(&mut *self.ctx, &mut iter);
                let Some(pkt) = pkt.as_ref() else { break };
                if pkt.kind == aom::AOM_CODEC_CX_FRAME_PKT {
                    let f = pkt.data.frame;
                    is_key |= f.flags & aom::AOM_FRAME_IS_KEY != 0;
                    let data = std::slice::from_raw_parts(f.buf.cast::<u8>(), f.sz);
                    out.extend_from_slice(data);
                }
            }
        }
        Ok((!out.is_empty()).then_some((out, is_key)))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: initialized by `new`, and not used after.
        unsafe { aom::aom_codec_destroy(&mut *self.ctx) };
    }
}

pub struct Decoder {
    /// `None` once rav1d panicked.
    ctx: Option<Dav1dContext>,
}

// SAFETY: the context is only used through `&mut self`, and rav1d does not
// tie it to a thread.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        let mut ctx = None;
        // SAFETY: `s` is filled before it is read, and both outlive the calls.
        let r = unsafe {
            let mut s = MaybeUninit::<Dav1dSettings>::uninit();
            dav1d::dav1d_default_settings(NonNull::new_unchecked(s.as_mut_ptr()));
            let mut s = s.assume_init();
            // a panic can be caught in our thread, not in its own
            s.n_threads = 1;
            // each frame out as soon as it is in
            s.max_frame_delay = 1;
            s.frame_size_limit = MAX_PIXELS;
            // or a member could fill our error output
            s.logger = Dav1dLogger::new(None, None);
            dav1d::dav1d_open(Some(NonNull::from(&mut ctx)), Some(NonNull::from(&mut s)))
        };
        if r.0 != 0 || ctx.is_none() {
            return Err(format!("AV1 decoder: error {}", r.0));
        }
        Ok(Self { ctx })
    }

    /// Decode a frame: `show` gets the pictures it makes, usually one. After
    /// an error, only a key frame can follow.
    pub fn decode(&mut self, frame: &[u8], mut show: impl FnMut(Planes)) -> Result<(), String> {
        if frame.is_empty() {
            return Err("AV1 decoder: empty frame".into());
        }
        if self.ctx.is_none() {
            return Err(OVER.into());
        }
        let mut data = Dav1dData::default();
        // SAFETY: `data` is empty, and gets as many bytes as are copied to it.
        unsafe {
            let to = dav1d::dav1d_data_create(Some(NonNull::from(&mut data)), frame.len());
            if to.is_null() {
                return Err("AV1 decoder: out of memory".into());
            }
            std::ptr::copy_nonoverlapping(frame.as_ptr(), to, frame.len());
        }
        let result = self.send(&mut data, &mut show);
        // SAFETY: what `send` left of it, maybe nothing.
        unsafe { dav1d::dav1d_data_unref(Some(NonNull::from(&mut data))) };
        if result.is_err() {
            // SAFETY: the context is open.
            let _ = self.call(|ctx| unsafe { dav1d::dav1d_flush(ctx) });
        }
        result
    }

    fn send(&mut self, data: &mut Dav1dData, show: &mut impl FnMut(Planes)) -> Result<(), String> {
        let to = NonNull::from(&mut *data);
        // SAFETY: the context is open, and `data` was made by rav1d, which
        // takes it whole: `pictures` left nothing before it.
        let r = self.call(|ctx| unsafe { dav1d::dav1d_send_data(Some(ctx), Some(to)).0 });
        if r.is_err() {
            // it panicked with the frame in its hands, and released it
            // on the way out: what `data` says of it is void
            // SAFETY: valid to write to, and nothing is dropped.
            unsafe { to.write(Dav1dData::default()) };
        }
        let r = r?;
        if r < 0 {
            return Err(format!("AV1 decoder: error {r}"));
        }
        self.pictures(show)
    }

    fn pictures(&mut self, show: &mut impl FnMut(Planes)) -> Result<(), String> {
        let mut made = 0;
        loop {
            let mut pic = Dav1dPicture::default();
            let to = NonNull::from(&mut pic);
            // SAFETY: the context is open, and `pic` empty as it must be.
            let r = self.call(|ctx| unsafe { dav1d::dav1d_get_picture(Some(ctx), Some(to)).0 })?;
            made += usize::from(r == 0);
            let fits = made <= PICTURES;
            // SAFETY: a picture is whole, and valid until released below.
            let shown = (r == 0 && fits).then(|| unsafe { planes(&pic).map(&mut *show) });
            // SAFETY: given by `dav1d_get_picture`, even without a picture,
            // and not used after. What the first call leaves in `pic` is an
            // empty picture of its own, with one allocation, which nothing
            // else would release: 48 bytes for each.
            unsafe {
                dav1d::dav1d_picture_unref(Some(NonNull::from(&mut pic)));
                drop(pic.itut_t35_ref.take().map(|r| r.into_arc()));
            }
            match shown {
                _ if !fits => return Err("AV1 decoder: too many pictures in a frame".into()),
                Some(shown) => shown.ok_or("AV1 decoder: only 8 bit 4:2:0 is expected")?,
                None if r == -EAGAIN => return Ok(()),
                None => return Err(format!("AV1 decoder: picture: error {r}")),
            }
        }
    }

    /// Call rav1d. When it panics, on a frame its authors did not think of,
    /// this decoder is over but the program is not.
    fn call<T>(&mut self, f: impl FnOnce(Dav1dContext) -> T) -> Result<T, String> {
        let ctx = self.ctx.ok_or(OVER)?;
        catch_unwind(AssertUnwindSafe(|| f(ctx))).map_err(|_| {
            // it is Rust, without threads of its own: unwinding left it whole,
            // and closing it only releases what it holds
            let _ = catch_unwind(AssertUnwindSafe(|| self.close()));
            "AV1 decoder: panic".into()
        })
    }

    fn close(&mut self) {
        let mut ctx = self.ctx.take();
        if ctx.is_some() {
            // SAFETY: opened by `new`, and not used after.
            unsafe { dav1d::dav1d_close(Some(NonNull::from(&mut ctx))) };
        }
    }
}

/// Most pictures a frame makes: ours makes one, and a frame of a few bytes
/// can ask for one of each of those before it.
const PICTURES: usize = 4;

/// The error of a decoder that panicked.
const OVER: &str = "AV1 decoder: it failed earlier";

/// The platform's, as rav1d has it.
const EAGAIN: i32 = if cfg!(any(target_os = "macos", target_os = "freebsd")) {
    35
} else {
    11
};

/// # Safety
/// `pic` was given by `dav1d_get_picture` and not released.
unsafe fn planes(pic: &Dav1dPicture) -> Option<Planes<'_>> {
    let p = &pic.p;
    if p.bpc != 8 || p.layout != DAV1D_PIXEL_LAYOUT_I420 {
        return None;
    }
    let (w, h) = (p.w as usize, p.h as usize);
    let strides = [pic.stride[0], pic.stride[1]].map(usize::try_from);
    let (y_stride, uv_stride) = (strides[0].ok()?, strides[1].ok()?);
    let plane = |i: usize, stride: usize, w: usize, h: usize| {
        let at = pic.data[i]?.as_ptr() as *const u8;
        // SAFETY: rav1d allocates `stride` bytes for each of the rows.
        Some(unsafe { std::slice::from_raw_parts(at, stride * (h - 1) + w) })
    };
    // SAFETY: a picture keeps its sequence header.
    let header = unsafe { pic.seq_hdr?.as_ref() };
    Some(Planes {
        width: p.w as u32,
        height: p.h as u32,
        y: plane(0, y_stride, w, h)?,
        u: plane(1, uv_stride, w.div_ceil(2), h.div_ceil(2))?,
        v: plane(2, uv_stride, w.div_ceil(2), h.div_ceil(2))?,
        y_stride,
        uv_stride,
        colors: Colors {
            bt601: matches!(header.mtrx, DAV1D_MC_BT601 | DAV1D_MC_BT470BG),
            full: header.color_range != 0,
        },
    })
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::{Order, Pixels, Scaler, to_bgra};

    /// A gradient with a white square that moves with `n`.
    fn scene(w: u32, h: u32, n: u32) -> I420 {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let inside = (n * 4..n * 4 + 40).contains(&x) && (20..60).contains(&y);
                px.extend(if inside {
                    [255; 4]
                } else {
                    [(x * 200 / w) as u8, (y * 200 / h) as u8, 90, 255]
                });
            }
        }
        let mut out = I420::default();
        let px = Pixels::new(&px, w, h, w as usize * 4, Order::Rgba).unwrap();
        Scaler::default().convert(px, (w, h), &mut out);
        out
    }

    fn config(source: Source, width: u32, height: u32) -> Config {
        Config {
            source,
            width,
            height,
            fps: 30,
            bps: 600_000,
        }
    }

    fn psnr(a: &I420, b: &Planes) -> f64 {
        let (w, h) = (a.width as usize, a.height as usize);
        let mut sum = 0u64;
        for y in 0..h {
            for (p, q) in a.y[y * w..][..w].iter().zip(&b.y[y * b.y_stride..]) {
                sum += u64::from(p.abs_diff(*q)).pow(2);
            }
        }
        10.0 * (65025.0 / (sum as f64 / (w * h) as f64).max(1e-3)).log10()
    }

    #[test]
    fn what_is_encoded_is_seen() {
        for source in Source::ALL {
            let mut enc = Encoder::new(config(source, 320, 180)).unwrap();
            let mut dec = Decoder::new().unwrap();
            let mut keys = Vec::new();
            for n in 0..12 {
                let p = scene(320, 180, n);
                let (data, key) = enc.encode(&p, n == 6).unwrap().unwrap();
                if key {
                    keys.push(n);
                }
                let mut shown = 0;
                dec.decode(&data, |out| {
                    shown += 1;
                    assert_eq!((out.width, out.height), (320, 180));
                    assert_eq!(out.colors, Colors::OURS);
                    let db = psnr(&p, &out);
                    assert!(db > 30.0, "{source:?} frame {n}: {db:.1} dB");
                    assert_eq!(to_bgra(out, false).len(), 320 * 180 * 4);
                })
                .unwrap();
                assert_eq!(shown, 1, "each frame at once");
            }
            assert_eq!(keys, [0, 6]);
            assert_eq!(enc.at, 12, "each frame at its own time");
        }
    }

    #[test]
    fn the_rate_is_followed() {
        let mut enc = Encoder::new(config(Source::Camera, 320, 180)).unwrap();
        let mut noise = 1u32;
        let mut size = |enc: &mut Encoder, frames: u32| -> usize {
            (0..frames)
                .map(|n| {
                    let mut p = scene(320, 180, n % 60);
                    for y in &mut p.y {
                        noise ^= noise << 13;
                        noise ^= noise >> 17;
                        noise ^= noise << 5;
                        *y = y.saturating_add((noise % 24) as u8);
                    }
                    enc.encode(&p, false).unwrap().map_or(0, |(d, _)| d.len())
                })
                .sum()
        };
        size(&mut enc, 30);
        let high = size(&mut enc, 60);
        enc.set_rate(150_000);
        size(&mut enc, 30);
        let low = size(&mut enc, 60);
        // two seconds at 600 then 150 kb/s
        assert!((100_000..200_000).contains(&high), "{high}");
        assert!((25_000..60_000).contains(&low), "{low}");
    }

    #[test]
    fn a_new_size_starts_with_a_key_frame_and_the_decoder_follows() {
        let mut dec = Decoder::new().unwrap();
        for (w, h) in [(320, 180), (640, 360), (322, 182)] {
            let mut enc = Encoder::new(config(Source::Screen, w, h)).unwrap();
            let (data, key) = enc.encode(&scene(w, h, 0), false).unwrap().unwrap();
            assert!(key);
            let mut sizes = Vec::new();
            dec.decode(&data, |p| sizes.push((p.width, p.height)))
                .unwrap();
            assert_eq!(sizes, [(w, h)]);
        }
    }

    /// Found by fuzzing: rav1d 1.1.0 aborted on it.
    #[test]
    fn a_torn_frame_is_an_error() {
        let mut left = &include_bytes!("../../../fuzz/seeds/picture/torn")[..];
        let mut dec = Decoder::new().unwrap();
        let mut errors = 0;
        while let [a, b, rest @ ..] = left {
            let len = usize::from(u16::from_be_bytes([*a, *b])).min(rest.len());
            errors += u32::from(dec.decode(&rest[..len], |_| ()).is_err());
            left = &rest[len..];
        }
        assert!(errors > 0);
        let mut enc = Encoder::new(config(Source::Camera, 320, 180)).unwrap();
        let (frame, _) = enc.encode(&scene(320, 180, 0), true).unwrap().unwrap();
        let mut n = 0;
        dec.decode(&frame, |_| n += 1).unwrap();
        assert_eq!(n, 1, "the decoder still works");
    }

    #[test]
    fn a_panic_of_the_decoder_ends_it_and_nothing_else() {
        let mut dec = Decoder::new().unwrap();
        assert_eq!(dec.call(|_| 7), Ok(7));
        let r: Result<(), _> = dec.call(|_| panic!("as rav1d would"));
        assert_eq!(r, Err("AV1 decoder: panic".into()));
        let r = dec.decode(&[1], |_| ());
        assert_eq!(r, Err(OVER.into()));
    }

    /// The frame was released twice. Fuzzing sees it, with the same frame.
    #[test]
    fn a_frame_that_makes_the_decoder_panic_is_released_once() {
        let seed = include_bytes!("../../../fuzz/seeds/picture/panic");
        for _ in 0..100 {
            let mut dec = Decoder::new().unwrap();
            let r = dec.decode(&seed[2..], |_| ());
            // an overflow, which optimized builds do not check
            if cfg!(debug_assertions) {
                assert_eq!(r, Err("AV1 decoder: panic".into()));
            }
        }
    }

    #[test]
    fn a_frame_makes_a_few_pictures_at_most() {
        let mut enc = Encoder::new(config(Source::Camera, 320, 180)).unwrap();
        let frames: Vec<Vec<u8>> = (0..=PICTURES as u32)
            .map(|n| enc.encode(&scene(320, 180, n), false).unwrap().unwrap().0)
            .collect();
        let mut dec = Decoder::new().unwrap();
        let mut n = 0;
        dec.decode(&frames[..PICTURES].concat(), |_| n += 1)
            .unwrap();
        assert_eq!(n, PICTURES);
        let r = dec.decode(&frames.concat(), |_| n += 1);
        assert_eq!(r, Err("AV1 decoder: too many pictures in a frame".into()));
        assert_eq!(n, 2 * PICTURES, "the one too many is not shown");
        assert!(
            dec.decode(&frames[1], |_| panic!("without its key frame"))
                .is_err()
        );
        dec.decode(&frames[0], |_| n += 1).unwrap();
        assert_eq!(n, 2 * PICTURES + 1);
    }

    #[test]
    fn garbage_is_an_error_and_a_key_frame_recovers() {
        let mut enc = Encoder::new(config(Source::Camera, 320, 180)).unwrap();
        let frames: Vec<Vec<u8>> = (0..4)
            .map(|n| enc.encode(&scene(320, 180, n), n == 3).unwrap().unwrap().0)
            .collect();
        let mut dec = Decoder::new().unwrap();
        assert!(dec.decode(&[], |_| ()).is_err());
        assert!(dec.decode(&[0xFF; 100], |_| ()).is_err());
        assert!(
            dec.decode(&frames[1], |_| panic!("without its key frame"))
                .is_err()
        );
        let mut n = 0;
        for f in [&frames[0], &frames[1], &frames[3]] {
            dec.decode(f, |_| n += 1).unwrap();
        }
        assert_eq!(n, 3);
        let mut more = frames[3].clone();
        more.extend([0xFF; 100]);
        let r = dec.decode(&more, |_| n += 1);
        assert!(r.is_err(), "garbage after a picture");
        assert_eq!(n, 4);
        let mut torn = frames[0].clone();
        torn.truncate(torn.len() / 2);
        let _ = dec.decode(&torn, |_| ());
        dec.decode(&frames[3], |_| n += 1).unwrap();
        assert_eq!(n, 5);
    }
}
