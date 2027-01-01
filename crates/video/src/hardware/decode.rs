//! The videos of others, decoded by the graphics card.

use super::bits::Sequence;
use super::{CHECKED, FRAMES, KEY_AT, LIKE, likeness, nal, obu, platform, scene};
use crate::Codec;
use crate::codec::{Decoder, Encoder, MAX_PIXELS};
use crate::picture::{I420, Planes};
use std::sync::Arc;

/// Pixels from which the card is worth it. Smaller videos cost the processor
/// little, and a card has room for a few decoders, not for one per member.
pub const WORTH_IT: u32 = 960 * 540;

/// One way to decode with a card, one size of picture.
pub trait DecodeWith {
    /// The picture of a frame, at once.
    fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String>;
}

/// Opens a decoder for a video, of an even width and height.
pub type OpenDecoder = Arc<dyn Fn(&Sequence) -> Result<Box<dyn DecodeWith>, String> + Send + Sync>;

/// The decoders of this machine's cards, by name, the best first.
pub fn decoders(codec: Codec) -> Vec<(String, OpenDecoder)> {
    platform::decoders(codec)
}

/// [`scene`]s encoded by x264 and x265, each frame after a delimiter: see the
/// example `scene`.
const HEVC: &[u8] = include_bytes!("scene.h265");
const H264: &[u8] = include_bytes!("scene.h264");

/// What a key frame says of its video, if a decoder can start from it.
pub fn start(codec: Codec, frame: &[u8]) -> Option<Sequence> {
    match codec {
        Codec::Av1 => obu::start(frame),
        other => nal::start(other, frame),
    }
}

/// Whether the card makes the right pictures, each at once, from the first key
/// frame and from another.
pub fn check_decoder(codec: Codec, open: &OpenDecoder) -> Result<(), String> {
    match codec {
        Codec::Av1 => check_av1(open),
        Codec::Hevc => check_scene(codec, HEVC, open),
        Codec::H264 => check_scene(codec, H264, open),
    }
}

/// The pictures look like what was encoded.
fn check_scene(codec: Codec, video: &[u8], open: &OpenDecoder) -> Result<(), String> {
    let (mut all, mut late) = (None, None);
    let mut made = I420::default();
    for (n, frame) in (0..).zip(nal::frames(codec, video)) {
        for (from, d) in [(0, &mut all), (KEY_AT, &mut late)] {
            if n == from {
                let start = start(codec, &frame).ok_or("the sample starts with no key frame")?;
                *d = Some(open(&start)?);
            }
        }
        for d in [&mut all, &mut late].into_iter().flatten() {
            d.decode(&frame, &mut made)?;
            let db = likeness(&scene(n), made.planes());
            match db >= LIKE {
                true => {}
                false => return Err(format!("frame {n}: looks like {db:.0} dB")),
            }
        }
    }
    Ok(())
}

/// The pictures are those that our decoder makes, to the bit.
fn check_av1(open: &OpenDecoder) -> Result<(), String> {
    let mut encoder = Encoder::new(CHECKED)?;
    let mut ours = Decoder::new()?;
    let (mut all, mut late) = (None, None);
    let (mut right, mut made) = (I420::default(), I420::default());
    for n in 0..FRAMES {
        let frame = encoder.encode(&scene(n), n == KEY_AT)?;
        let (frame, _) = frame.ok_or("our encoder skipped a frame")?;
        ours.decode(&frame, |p| copy(p, &mut right))?;
        for (from, d) in [(0, &mut all), (KEY_AT, &mut late)] {
            if n == from {
                let start = obu::start(&frame).ok_or("our encoder made no key frame")?;
                *d = Some(open(&start)?);
            }
        }
        for d in [&mut all, &mut late].into_iter().flatten() {
            d.decode(&frame, &mut made)?;
            if (&made.y, &made.u, &made.v) != (&right.y, &right.u, &right.v) {
                let db = likeness(&right, made.planes());
                return Err(format!("frame {n}: like ours by {db:.0} dB only"));
            }
        }
    }
    Ok(())
}

fn copy(p: Planes, to: &mut I420) {
    (to.width, to.height) = (p.width, p.height);
    let (w, h) = (p.width as usize, p.height as usize);
    for (from, stride, w, h, to) in [
        (p.y, p.y_stride, w, h, &mut to.y),
        (p.u, p.uv_stride, w / 2, h / 2, &mut to.u),
        (p.v, p.uv_stride, w / 2, h / 2, &mut to.v),
    ] {
        to.clear();
        for row in from.chunks(stride).take(h) {
            to.extend(&row[..w]);
        }
    }
}

/// What cards make: the two colors together, in rows of so many bytes.
/// Refused if there is not enough for the picture.
#[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
pub fn from_nv12(
    (y, y_stride): (&[u8], usize),
    (uv, uv_stride): (&[u8], usize),
    (width, height): (u32, u32),
    to: &mut I420,
) -> Result<(), String> {
    let (w, h) = (width as usize, height as usize);
    let enough = |plane: &[u8], stride: usize, rows: usize| {
        stride >= w && plane.len() >= stride * (rows - 1) + w
    };
    if !enough(y, y_stride, h) || !enough(uv, uv_stride, h / 2) {
        return Err("the picture is not whole".into());
    }
    (to.width, to.height) = (width, height);
    for plane in [&mut to.y, &mut to.u, &mut to.v] {
        plane.clear();
    }
    for row in y.chunks(y_stride).take(h) {
        to.y.extend(&row[..w]);
    }
    for row in uv.chunks(uv_stride).take(h / 2) {
        let pairs = row[..w].as_chunks::<2>().0;
        to.u.extend(pairs.iter().map(|p| p[0]));
        to.v.extend(pairs.iter().map(|p| p[1]));
    }
    Ok(())
}

/// Decodes one video. AV1: on the card if it is large enough and the card
/// works, otherwise with our own decoder, as when the card fails on it. The
/// others: on the card only.
#[derive(Default)]
pub struct Player {
    card: Option<(Box<dyn DecodeWith>, Sequence)>,
    ours: Option<Decoder>,
    /// The card failed on this video.
    failed: bool,
    picture: I420,
}

impl Player {
    /// Decode a frame: `show` gets the pictures it makes, usually one. After
    /// an error, only a key frame can follow. `card`: what opens the card's
    /// decoder, if it may be used. It is taken up at a key frame, and left at
    /// once, which is an error between key frames.
    pub fn decode(
        &mut self,
        codec: Codec,
        frame: &[u8],
        card: Option<&OpenDecoder>,
        mut show: impl FnMut(Planes),
    ) -> Result<(), String> {
        let start = start(codec, frame);
        if let Some(s) = &start {
            // a card that was given up since has been tried again when it
            // is back
            self.failed &= card.is_some();
            self.start(s, card.filter(|_| !self.failed));
        } else if self.card.is_some() && card.is_none() {
            self.card = None;
            return Err("the graphics card is not used any more".into());
        }
        if let Some((decoder, s)) = &mut self.card {
            let size = |p: &I420| (p.width, p.height) == (s.width, s.height);
            match decoder.decode(frame, &mut self.picture) {
                Ok(()) if size(&self.picture) => {
                    let mut p = self.picture.planes();
                    p.colors = s.colors;
                    show(p);
                    return Ok(());
                }
                made => {
                    let why = made.err().unwrap_or("another size".into());
                    tracing::warn!("video: this one is no more decoded by the card: {why}");
                    (self.card, self.failed) = (None, true);
                    if start.is_none() {
                        return Err(why);
                    }
                }
            }
        }
        if codec != Codec::Av1 {
            return Err(format!("no card to decode {codec}"));
        }
        let ours = match &mut self.ours {
            Some(d) => d,
            none => none.insert(Decoder::new()?),
        };
        ours.decode(frame, show)
    }

    /// Whether the card failed on this video, and nothing else decodes it.
    pub fn lost(&self, codec: Codec) -> bool {
        self.failed && codec != Codec::Av1
    }

    fn start(&mut self, s: &Sequence, card: Option<&OpenDecoder>) {
        let pixels = u64::from(s.width) * u64::from(s.height);
        let least = if s.codec == Codec::Av1 { WORTH_IT } else { 1 };
        let sizes = u64::from(least)..=u64::from(MAX_PIXELS);
        let even = s.width.is_multiple_of(2) && s.height.is_multiple_of(2);
        let Some(open) = card.filter(|_| even && sizes.contains(&pixels)) else {
            self.card = None;
            return;
        };
        if self.card.as_ref().is_some_and(|(_, before)| before == s) {
            return;
        }
        // the one before first: a card has room for so many
        self.card = None;
        match open(s) {
            Ok(d) => {
                self.card = Some((d, s.clone()));
                self.ours = None;
            }
            Err(e) => {
                tracing::warn!("video: the graphics card has no decoder for it: {e}");
                self.failed = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::codec::Config;
    use std::sync::Mutex;

    /// A card, whose driver may have a flaw.
    #[derive(Clone, Copy, PartialEq)]
    enum Flaw {
        None,
        /// One point is wrong.
        Wrong,
        Late,
        OnlyFirst,
        FailsAt(u32),
        /// Two points are missing in each row.
        Narrow,
    }

    struct Fake {
        decoder: Decoder,
        flaw: Flaw,
        n: u32,
    }

    impl DecodeWith for Fake {
        fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
            self.n += 1;
            if self.flaw == Flaw::FailsAt(self.n) {
                return Err("lost".into());
            }
            self.decoder.decode(frame, |p| copy(p, to))?;
            match self.flaw {
                Flaw::Wrong => to.y[0] ^= 0xFF,
                Flaw::Narrow => to.width -= 2,
                Flaw::Late if self.n == 1 => return Err("later".into()),
                _ => {}
            }
            Ok(())
        }
    }

    type Sizes = Arc<Mutex<Vec<(u32, u32)>>>;

    /// The sizes it was opened for are written down.
    fn fake(flaw: Flaw) -> (OpenDecoder, Sizes) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let list = opened.clone();
        let open = move |s: &Sequence| {
            let mut list = list.lock().unwrap();
            list.push((s.width, s.height));
            if flaw == Flaw::OnlyFirst && list.len() > 1 {
                return Err("no room".into());
            }
            let decoder = Decoder::new()?;
            Ok(Box::new(Fake {
                decoder,
                flaw,
                n: 0,
            }) as Box<dyn DecodeWith>)
        };
        (Arc::new(open), opened)
    }

    #[test]
    fn a_card_is_used_only_if_its_pictures_are_ours() {
        assert_eq!(check_decoder(Codec::Av1, &fake(Flaw::None).0), Ok(()));
        for (flaw, why) in [
            (Flaw::Wrong, "frame 0: like ours by"),
            (Flaw::Late, "later"),
            (Flaw::OnlyFirst, "no room"),
            (Flaw::FailsAt(8), "lost"),
        ] {
            let e = check_decoder(Codec::Av1, &fake(flaw).0).unwrap_err();
            assert!(e.starts_with(why), "{e}");
        }
    }

    /// Frames of plain pictures, a key frame first and at each of `keys`.
    fn video(width: u32, height: u32, count: usize, keys: &[usize]) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(Config {
            source: Source::Camera,
            width,
            height,
            fps: 30,
            bps: 500_000,
        })
        .unwrap();
        let (w, h) = (width as usize, height as usize);
        let picture = I420 {
            width,
            height,
            y: vec![90; w * h],
            u: vec![100; w.div_ceil(2) * h.div_ceil(2)],
            v: vec![150; w.div_ceil(2) * h.div_ceil(2)],
        };
        let frame = |n| encoder.encode(&picture, keys.contains(&n));
        (0..count)
            .map(frame)
            .map(|f| f.unwrap().unwrap().0)
            .collect()
    }

    /// The sizes shown for a frame, or none after an error.
    fn seen(p: &mut Player, frame: &[u8], card: Option<&OpenDecoder>) -> Vec<(u32, u32)> {
        let mut sizes = Vec::new();
        let r = p.decode(Codec::Av1, frame, card, |p| {
            assert!(p.y[0].abs_diff(90) < 4 && p.v[0].abs_diff(150) < 4);
            sizes.push((p.width, p.height));
        });
        assert_eq!(r.is_ok(), !sizes.is_empty(), "{r:?}");
        sizes
    }

    #[test]
    fn large_videos_go_to_the_card_and_each_size_has_its_decoder() {
        let (open, opened) = fake(Flaw::None);
        let mut p = Player::default();
        let sizes = [(640, 360), (960, 540), (1280, 720), (640, 360)];
        for (w, h) in sizes {
            for f in video(w, h, 4, &[2]) {
                assert_eq!(seen(&mut p, &f, Some(&open)), [(w, h)]);
            }
            assert_eq!(p.card.is_some(), (w, h) != (640, 360));
            assert_eq!(p.ours.is_some(), (w, h) == (640, 360));
        }
        assert_eq!(*opened.lock().unwrap(), sizes[1..3]);
    }

    #[test]
    fn a_failure_leaves_that_video_to_the_processor() {
        let frames = video(960, 540, 6, &[4]);
        // on a key frame, nothing is lost
        let (open, opened) = fake(Flaw::FailsAt(1));
        let mut p = Player::default();
        for f in &frames {
            assert_eq!(seen(&mut p, f, Some(&open)), [(960, 540)]);
        }
        assert_eq!(opened.lock().unwrap().len(), 1);
        // later, up to the next one
        let (open, opened) = fake(Flaw::FailsAt(3));
        let mut p = Player::default();
        let shown = frames.iter().map(|f| seen(&mut p, f, Some(&open)).len());
        assert_eq!(shown.collect::<Vec<_>>(), [1, 1, 0, 0, 1, 1]);
        assert_eq!(opened.lock().unwrap().len(), 1);
        // a picture that is not the one it said
        let (open, _) = fake(Flaw::Narrow);
        let mut p = Player::default();
        assert_eq!(seen(&mut p, &frames[0], Some(&open)), [(960, 540)]);
        assert!(p.failed && p.card.is_none());
        // no room for it
        let (open, _) = fake(Flaw::OnlyFirst);
        assert!(open(&obu::start(&frames[0]).unwrap()).is_ok());
        assert_eq!(
            seen(&mut Player::default(), &frames[0], Some(&open)).len(),
            1
        );
    }

    #[test]
    fn a_card_that_is_back_is_tried_again_on_the_video_it_failed_on() {
        let frames = video(960, 540, 4, &[1, 2, 3]);
        let (open, _) = fake(Flaw::FailsAt(1));
        let mut p = Player::default();
        assert_eq!(seen(&mut p, &frames[0], Some(&open)).len(), 1);
        assert!(p.failed && p.lost(Codec::Hevc));
        // while the card is used for the others, not for this one
        assert_eq!(seen(&mut p, &frames[1], Some(&open)).len(), 1);
        assert!(p.failed && p.card.is_none());
        // given up for all, then back
        assert_eq!(seen(&mut p, &frames[2], None).len(), 1);
        assert!(!p.failed && !p.lost(Codec::Hevc));
        let (mended, opened) = fake(Flaw::None);
        assert_eq!(seen(&mut p, &frames[3], Some(&mended)).len(), 1);
        assert!(p.card.is_some());
        assert_eq!(opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn odd_sizes_stay_on_the_processor() {
        let known = obu::start(&video(960, 540, 1, &[])[0]).unwrap();
        for (width, height, on_card) in [(962, 542, true), (961, 542, false), (962, 541, false)] {
            let (mut p, s) = (Player::default(), known.clone());
            let s = Sequence { width, height, ..s };
            p.start(&s, Some(&fake(Flaw::None).0));
            assert_eq!(p.card.is_some(), on_card, "{width}x{height}");
        }
    }

    /// A card that knows by heart what the samples show, or says it does.
    fn knows(shift: u32) -> OpenDecoder {
        struct Knows(u32);
        impl DecodeWith for Knows {
            fn decode(&mut self, frame: &[u8], to: &mut I420) -> Result<(), String> {
                if frame.len() < 9 {
                    return Err("lost".into());
                }
                *to = scene(self.0);
                self.0 += 1;
                Ok(())
            }
        }
        let opened = Mutex::new(0);
        Arc::new(move |_| {
            let mut opened = opened.lock().unwrap();
            *opened += 1;
            let from = if *opened == 1 { 0 } else { KEY_AT };
            Ok(Box::new(Knows(from + shift)) as Box<dyn DecodeWith>)
        })
    }

    #[test]
    fn a_card_is_tried_with_a_video_made_elsewhere() {
        for codec in [Codec::Hevc, Codec::H264] {
            assert_eq!(check_decoder(codec, &knows(0)), Ok(()));
            let e = check_decoder(codec, &knows(3)).unwrap_err();
            assert!(e.starts_with("frame 0: looks like"), "{e}");
            assert!(check_decoder(codec, &fake(Flaw::OnlyFirst).0).is_err());
        }
        for (codec, file) in [(Codec::Hevc, HEVC), (Codec::H264, H264)] {
            let frames: Vec<_> = nal::frames(codec, file).collect();
            assert_eq!(frames.len(), FRAMES as usize);
            for (n, f) in (0..).zip(frames) {
                let size = start(codec, &f).map(|s| (s.width, s.height, s.colors));
                let expected = (1280, 720, crate::picture::Colors::OURS);
                assert_eq!(size, (n == 0 || n == KEY_AT).then_some(expected));
            }
        }
    }

    #[test]
    fn only_a_card_decodes_the_other_codecs() {
        let frames: Vec<_> = nal::frames(Codec::H264, H264).collect();
        let mut p = Player::default();
        let decode = |p: &mut Player, frame: &[u8], card: Option<&OpenDecoder>| {
            let mut shown = 0;
            p.decode(Codec::H264, frame, card, |_| shown += 1)?;
            Ok::<_, String>(shown)
        };
        assert!(decode(&mut p, &frames[0], None).is_err() && !p.lost(Codec::H264));
        let card = knows(0);
        assert!(decode(&mut p, &frames[1], Some(&card)).is_err() && !p.lost(Codec::H264));
        assert_eq!(decode(&mut p, &frames[0], Some(&card)), Ok(1));
        assert_eq!(decode(&mut p, &frames[1], Some(&card)), Ok(1));
        assert!(decode(&mut p, &[0, 0, 1], Some(&card)).is_err() && p.lost(Codec::H264));
        assert!(!p.lost(Codec::Av1), "ours decodes it");
        assert!(decode(&mut p, &frames[0], Some(&card)).is_err());
        // AV1 goes on
        let av1 = &video(960, 540, 1, &[])[0];
        assert_eq!(seen(&mut p, av1, Some(&card)), [(960, 540)]);
        // of any size
        let mut p = Player::default();
        let small = |codec| Sequence {
            codec,
            width: 320,
            height: 180,
            ..start(Codec::H264, &frames[0]).unwrap()
        };
        p.start(&small(Codec::Av1), Some(&card));
        assert!(p.card.is_none());
        p.start(&small(Codec::H264), Some(&card));
        assert!(p.card.is_some());
    }

    #[test]
    fn a_copy_has_the_picture_and_nothing_around_it() {
        let (y, uv): (Vec<u8>, Vec<u8>) = ((0..60).collect(), (100..140).collect());
        let mut to = I420::default();
        let p = Planes {
            width: 4,
            height: 4,
            y: &y,
            u: &uv,
            v: &uv[1..],
            y_stride: 10,
            uv_stride: 5,
            colors: crate::picture::Colors::OURS,
        };
        copy(p, &mut to);
        assert_eq!((to.width, to.height), (4, 4));
        let rows = [0..4, 10..14, 20..24, 30..34];
        assert_eq!(to.y, rows.into_iter().flatten().collect::<Vec<u8>>());
        assert_eq!(to.u, [100, 101, 105, 106]);
        assert_eq!(to.v, [101, 102, 106, 107]);
    }

    #[test]
    fn the_card_is_taken_at_a_key_frame_and_left_at_once() {
        let frames = video(960, 540, 8, &[2, 6]);
        let (open, opened) = fake(Flaw::None);
        let mut p = Player::default();
        let mut on = Vec::new();
        for (n, f) in frames.iter().enumerate() {
            let card = (1..4).contains(&n).then_some(&open);
            on.push((seen(&mut p, f, card).len(), p.card.is_some()));
        }
        let (ours, card, none) = ((1, false), (1, true), (0, false));
        assert_eq!(on, [ours, ours, card, card, none, none, ours, ours]);
        assert_eq!(opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn nv12_without_its_padding() {
        let y: Vec<u8> = (0..24).collect();
        // and a row of colors too many
        let uv: Vec<u8> = (100..118).collect();
        let mut to = I420::default();
        from_nv12((&y, 6), (&uv, 6), (4, 4), &mut to).unwrap();
        assert_eq!((to.width, to.height), (4, 4));
        assert_eq!(
            to.y,
            [0, 1, 2, 3, 6, 7, 8, 9, 12, 13, 14, 15, 18, 19, 20, 21]
        );
        assert_eq!(
            (to.u, to.v),
            (vec![100, 102, 106, 108], vec![101, 103, 107, 109])
        );
        let mut to = I420::default();
        assert!(from_nv12((&y[..22], 6), (&uv[..10], 6), (4, 4), &mut to).is_ok());
        assert!(from_nv12((&y[..21], 6), (&uv, 6), (4, 4), &mut to).is_err());
        assert!(from_nv12((&y, 6), (&uv[..9], 6), (4, 4), &mut to).is_err());
        assert!(from_nv12((&y, 3), (&uv, 6), (4, 4), &mut to).is_err());
        assert!(from_nv12((&y, 6), (&uv, 3), (4, 4), &mut to).is_err());
    }
}
