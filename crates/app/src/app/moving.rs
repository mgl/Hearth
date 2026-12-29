//! Animated pictures (GIF, WebP). They are decoded as they play, at the size
//! they show: a long one holds a few frames in memory, never all of them.

use async_channel::{Receiver, Sender, bounded};
use gpui::{Context, ImageFormat, RenderImage, Task, Window, div, prelude::*};
use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frame, Frames, ImageDecoder, ImageResult, Limits, Rgba};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

/// Frames that nobody saw before it stops: it is out of sight.
const UNSEEN: u8 = 5;

/// Widest and highest picture that plays, and the memory its decoder takes.
const MAX_SIDE: u32 = 4096;
const MAX_MEMORY: u64 = 256 << 20;

/// The bytes of a picture that moves.
#[derive(Clone)]
struct Film {
    data: Arc<Vec<u8>>,
    webp: bool,
    /// Largest width and height to give the frames.
    size: (u32, u32),
}

pub(super) struct Moving {
    film: Film,
    frame: Option<Arc<RenderImage>>,
    unseen: u8,
    playing: Option<Task<()>>,
    /// It cannot be read.
    broken: bool,
}

impl Moving {
    /// `None` for a picture that does not move. Its frames fit in `size`.
    pub(super) fn new(format: ImageFormat, data: &Arc<Vec<u8>>, size: (u32, u32)) -> Option<Self> {
        let webp = match format {
            ImageFormat::Gif => false,
            ImageFormat::Webp => WebPDecoder::new(Cursor::new(&**data))
                .is_ok_and(|d| d.has_animation())
                .then_some(true)?,
            _ => return None,
        };
        let film = Film {
            data: data.clone(),
            webp,
            size,
        };
        Some(Self {
            film,
            frame: None,
            unseen: 0,
            playing: None,
            broken: false,
        })
    }

    /// The same, played in another size.
    pub(super) fn at(&self, size: (u32, u32)) -> Self {
        let film = Film {
            size,
            ..self.film.clone()
        };
        Self {
            film,
            frame: None,
            unseen: 0,
            playing: None,
            broken: false,
        }
    }

    /// It cannot be read.
    pub(super) fn broken(&self) -> bool {
        self.broken
    }

    fn play(&mut self, window: &Window, cx: &mut Context<Self>) {
        let frames = self.film.clone().play(cx);
        self.unseen = 0;
        self.playing = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let next = frames.recv().await.ok();
                let delay = next.as_ref().map(delay);
                let goes_on = this.update_in(cx, |this, window, cx| {
                    this.show(next, window, cx) && plays(window, cx)
                });
                let (Some(delay), Ok(true)) = (delay, goes_on) else {
                    break;
                };
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |this, _| this.playing = None);
        }));
    }

    /// Whether to go on with the frame that follows.
    fn show(&mut self, frame: Option<Frame>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let Some(frame) = frame else {
            self.broken = self.frame.is_none();
            return false;
        };
        let new = Arc::new(RenderImage::new([frame]));
        if let Some(old) = self.frame.replace(new) {
            let _ = window.drop_image(old);
        }
        self.unseen += 1;
        self.unseen < UNSEEN
    }
}

/// A window behind the others keeps still, as does everything for who asked
/// their system for less motion.
fn plays(window: &Window, cx: &gpui::App) -> bool {
    window.is_window_active() && !cx.reduce_motion()
}

impl Render for Moving {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.unseen = 0;
        let starts = self.frame.is_none() || plays(window, cx);
        if self.playing.is_none() && !self.broken && starts {
            self.play(window, cx);
        }
        let frame = self.frame.clone();
        div()
            .size_full()
            .children(frame.map(|f| gpui::img(f).size_full()))
    }
}

/// How long a frame shows. As in browsers, a GIF that asks for no delay gets
/// the usual one.
fn delay(frame: &Frame) -> Duration {
    match Duration::from(frame.delay()) {
        d if d <= Duration::from_millis(10) => Duration::from_millis(100),
        d => d,
    }
}

impl Film {
    /// The frames, over and over, as fast as they are taken. They end with
    /// the receiver, or if there is nothing to read.
    fn play<T: 'static>(self, cx: &Context<T>) -> Receiver<Frame> {
        let (tx, rx) = bounded(1);
        // the decoder cannot move between threads: it has its own
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = cx;
            let run = move || gpui::block_on(self.run(tx));
            if let Err(e) = std::thread::Builder::new().name("gif".into()).spawn(run) {
                tracing::warn!("animated picture: {e}");
            }
        }
        #[cfg(target_arch = "wasm32")]
        cx.spawn(async move |_, _| self.run(tx).await).detach();
        rx
    }

    async fn run(self, tx: Sender<Frame>) {
        loop {
            let frames = match self.frames() {
                Ok(frames) => frames,
                Err(e) => return tracing::debug!("animated picture: {e}"),
            };
            let mut count = 0;
            // what follows a damaged frame is lost
            for frame in frames.map_while(Result::ok) {
                count += 1;
                if tx.send(self.fit(frame)).await.is_err() {
                    return;
                }
            }
            if count < 2 {
                return;
            }
        }
    }

    fn frames(&self) -> ImageResult<Frames<'_>> {
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_MEMORY);
        let data = Cursor::new(&**self.data);
        if self.webp {
            let mut decoder = WebPDecoder::new(data)?;
            decoder.set_limits(limits)?;
            decoder.set_background_color(Rgba([0; 4]))?;
            Ok(decoder.into_frames())
        } else {
            let mut decoder = GifDecoder::new(data)?;
            decoder.set_limits(limits)?;
            Ok(decoder.into_frames())
        }
    }

    /// The frame at the size it shows, in GPUI's order of colors.
    fn fit(&self, frame: Frame) -> Frame {
        let delay = frame.delay();
        let mut picture = frame.into_buffer();
        let (w, h) = picture.dimensions();
        let (max_w, max_h) = self.size;
        let k = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h));
        if k < 1. {
            let side = |s: u32| ((f64::from(s) * k).round() as u32).max(1);
            picture = image::imageops::thumbnail(&picture, side(w), side(h));
        }
        for pixel in picture.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Frame::from_parts(picture, 0, 0, delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, RgbaImage};

    /// A GIF of one frame for each delay, in ms: the first one is red, the
    /// others blue.
    fn film(delays: &[u32], size: (u32, u32)) -> Film {
        let mut data = Vec::new();
        let mut gif = GifEncoder::new(&mut data);
        for (i, ms) in delays.iter().enumerate() {
            let color = if i == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            let picture = RgbaImage::from_pixel(80, 40, Rgba(color));
            let delay = Delay::from_numer_denom_ms(*ms, 1);
            gif.encode_frame(Frame::from_parts(picture, 0, 0, delay))
                .unwrap();
        }
        drop(gif);
        Film {
            data: Arc::new(data),
            webp: false,
            size,
        }
    }

    fn played(film: Film, count: usize) -> Vec<Frame> {
        let (tx, rx) = bounded(count);
        // the receiver ends with the frames asked for, and the film with it
        let taken = std::thread::spawn(move || {
            (0..count)
                .map_while(|_| rx.recv_blocking().ok())
                .collect::<Vec<_>>()
        });
        gpui::block_on(film.run(tx));
        taken.join().unwrap()
    }

    #[test]
    fn it_plays_over_and_over_at_the_size_it_shows() {
        let frames = played(film(&[50, 0], (20, 20)), 5);
        assert_eq!(frames.len(), 5);
        for (i, f) in frames.iter().enumerate() {
            assert_eq!(f.buffer().dimensions(), (20, 10));
            let (color, ms) = match i % 2 {
                0 => ([0, 0, 255, 255], 50), // red, in BGRA
                _ => ([255, 0, 0, 255], 100),
            };
            assert_eq!(f.buffer().get_pixel(5, 5).0, color);
            assert_eq!(delay(f), Duration::from_millis(ms));
        }
    }

    #[test]
    fn one_frame_shows_once_and_is_not_enlarged() {
        let frames = played(film(&[50], (200, 200)), 5);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].buffer().dimensions(), (80, 40));
    }

    #[test]
    fn what_cannot_be_read_ends() {
        let mut broken = film(&[50, 50], (20, 20));
        broken.data = Arc::new(b"GIF89a".to_vec());
        assert!(played(broken, 5).is_empty());
        let mut huge = film(&[50, 50], (20, 20));
        let data = Arc::make_mut(&mut huge.data);
        data[6..10].copy_from_slice(&[0xff; 4]); // its width and height
        assert!(played(huge, 5).is_empty());
    }
}
