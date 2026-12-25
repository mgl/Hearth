//! The encoder of one of our videos: the best codec that the others decode, on
//! the graphics card when it is worth it.

use hearth_video::codec::{self, Config};
use hearth_video::codecs::{Load, Means, choose};
use hearth_video::hardware::{self, Open, encodes, worth_it};
use hearth_video::picture::I420;
use hearth_video::{Codec, Codecs};

/// Encodes one format.
enum Encoder {
    Processor(Box<codec::Encoder>),
    Card(hardware::Encoder),
}

impl Encoder {
    fn new(c: Config, card: Option<Open>) -> Result<Self, String> {
        match card {
            Some(open) => open(c).map(Self::Card),
            None => codec::Encoder::new(c).map(|e| Self::Processor(Box::new(e))),
        }
    }

    fn encode(&mut self, p: &I420, bps: u32, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        match self {
            Self::Processor(e) => {
                e.set_rate(bps);
                e.encode(p, key)
            }
            Self::Card(e) => {
                e.set_rate(bps)?;
                e.encode(p, key).map(Some)
            }
        }
    }
}

/// What an encoder was made for: a size, a number of frames per second, a
/// codec, and the card or the processor.
type Made = ((u32, u32), u32, Codec, bool);

/// What an encoder may do.
#[derive(Clone, Copy)]
pub struct Terms {
    /// The codecs that all the others decode.
    pub read: Codecs,
    /// Whether it may be on the card.
    pub card: bool,
}

/// What became of a picture.
#[derive(Debug, PartialEq)]
pub enum Encoded {
    /// A frame, its codec, and whether it is a key frame; `None` if there is
    /// none for this picture.
    Frame(Option<(Vec<u8>, (Codec, bool))>),
    /// The card failed: another encoder is to take the same picture.
    Again,
}

pub struct Encoding {
    /// Opens an encoder on the card, if it works.
    card: Box<dyn Fn(Codec) -> Option<Open>>,
    give_up: Box<dyn Fn(Codec, &str)>,
    encoder: Option<(Encoder, Made)>,
    /// The processor was too slow for a format.
    slow: bool,
}

impl Encoding {
    pub fn new() -> Self {
        Self::on(|c| encodes(c).ready(), |c, why| encodes(c).give_up(why))
    }

    fn on(
        card: impl Fn(Codec) -> Option<Open> + 'static,
        give_up: impl Fn(Codec, &str) + 'static,
    ) -> Self {
        Self {
            card: Box::new(card),
            give_up: Box::new(give_up),
            encoder: None,
            slow: false,
        }
    }

    /// One frame of this format, a key frame if it is the first or if `key`
    /// asks for it.
    pub fn encode(
        &mut self,
        p: &I420,
        c: Config,
        terms: Terms,
        key: bool,
    ) -> Result<Encoded, String> {
        let load = match (self.slow, worth_it(&c)) {
            (true, _) => Load::TooMuch,
            (false, true) => Load::Heavy,
            (false, false) => Load::Light,
        };
        // it is tried once there is something for it only
        let wanted = terms.card && (load != Load::Light || !terms.read.has(Codec::Av1));
        let works = |c: &Codec| wanted && terms.read.has(*c) && (self.card)(*c).is_some();
        let means = Means {
            card: Codec::ALL.into_iter().filter(works).collect(),
            processor: Codecs::AV1,
        };
        let (codec, on_card) = choose(terms.read, means, load);
        let card = on_card.then(|| (self.card)(codec)).flatten();
        let on_card = card.is_some();
        let codec = if on_card { codec } else { Codec::Av1 };
        match self.frame(p, c, (codec, card), key) {
            Err(e) if on_card => {
                (self.give_up)(codec, &e);
                self.encoder = None;
                Ok(Encoded::Again)
            }
            made => Ok(Encoded::Frame(
                made?.map(|(data, key)| (data, (codec, key))),
            )),
        }
    }

    fn frame(
        &mut self,
        p: &I420,
        c: Config,
        (codec, card): (Codec, Option<Open>),
        key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let made_for = ((c.width, c.height), c.fps, codec, card.is_some());
        let encoder = match &mut self.encoder {
            Some((e, made)) if *made == made_for => e,
            other => {
                tracing::debug!(
                    "{:?}: {}x{}, {} frames/s, {} kb/s, {codec}, {}",
                    c.source,
                    c.width,
                    c.height,
                    c.fps,
                    c.bps / 1000,
                    card.as_ref().map_or("processor", |_| "graphics card"),
                );
                &mut other.insert((Encoder::new(c, card)?, made_for)).0
            }
        };
        encoder.encode(p, c.bps, key)
    }

    /// The last format took too long to encode: from now on, the card is
    /// worth it for any, unless it was the card.
    pub fn too_slow(&mut self) {
        if let Some((Encoder::Processor(_), _)) = self.encoder {
            self.slow = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_video::Source;
    use hearth_video::hardware::Backend;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    /// The processor, passed off as a card that fails on its third frame.
    struct Fake(codec::Encoder, u32);

    impl Backend for Fake {
        fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
            self.1 += 1;
            if self.1 == 3 {
                return Err("lost".into());
            }
            Ok(self.0.encode(p, key)?.ok_or("skipped")?.0)
        }

        fn set_rate(&mut self, bps: u32) -> Result<(), String> {
            self.0.set_rate(bps);
            Ok(())
        }
    }

    /// Frames that look like HEVC, the first one a key frame.
    struct Hevc(bool);

    impl Backend for Hevc {
        fn encode(&mut self, _: &I420, key: bool) -> Result<Vec<u8>, String> {
            let first = std::mem::take(&mut self.0);
            let kind = if first || key { 19 } else { 1 };
            Ok(vec![0, 0, 1, kind << 1, 1, 9])
        }

        fn set_rate(&mut self, _: u32) -> Result<(), String> {
            Ok(())
        }
    }

    fn fake(codec: Codec) -> Open {
        Arc::new(move |c| match codec {
            Codec::Av1 => {
                let fake = Fake(codec::Encoder::new(c)?, 0);
                Ok(hardware::Encoder::new(fake, codec, c))
            }
            _ => Ok(hardware::Encoder::new(Hevc(true), codec, c)),
        })
    }

    const SMALL: Config = Config {
        source: Source::Camera,
        width: 320,
        height: 180,
        fps: 30,
        bps: 300_000,
    };
    const LARGE: Config = Config {
        width: 1280,
        height: 720,
        ..SMALL
    };

    fn grey(c: Config) -> I420 {
        let n = (c.width * c.height) as usize;
        I420 {
            width: c.width,
            height: c.height,
            y: vec![90; n],
            u: vec![128; n / 4],
            v: vec![128; n / 4],
        }
    }

    /// With a card that works for AV1 until it is given up, and why it was.
    fn encoding() -> (Encoding, Rc<RefCell<Vec<String>>>) {
        with_card(&[Codec::Av1])
    }

    fn with_card(codecs: &'static [Codec]) -> (Encoding, Rc<RefCell<Vec<String>>>) {
        let why = Rc::new(RefCell::new(Vec::new()));
        let (lost, told) = (why.clone(), why.clone());
        let works = move |c| codecs.contains(&c) && lost.borrow().is_empty();
        let card = move |c| works(c).then(|| fake(c));
        let give_up = move |c, e: &str| told.borrow_mut().push(format!("{c}: {e}"));
        let e = Encoding::on(card, give_up);
        (e, why)
    }

    fn terms(card: bool) -> Terms {
        let read = Codec::ALL.into_iter().collect();
        Terms { read, card }
    }

    /// Whether it was a key frame, and made by the card.
    fn go(e: &mut Encoding, c: Config, allowed: bool, key: bool) -> (bool, bool) {
        let made = e.encode(&grey(c), c, terms(allowed), key).unwrap();
        let Encoded::Frame(Some((_, (codec, key)))) = made else {
            panic!("no frame");
        };
        assert_eq!(codec, Codec::Av1);
        (key, matches!(e.encoder, Some((Encoder::Card(_), _))))
    }

    #[test]
    fn the_card_takes_what_is_worth_it_when_allowed() {
        let (mut e, _) = encoding();
        assert_eq!(go(&mut e, SMALL, true, false), (true, false));
        assert_eq!(go(&mut e, SMALL, true, false), (false, false));
        assert_eq!(go(&mut e, SMALL, true, true), (true, false), "asked for");
        // another size, on another encoder
        assert_eq!(go(&mut e, LARGE, false, false), (true, false));
        assert_eq!(go(&mut e, LARGE, true, false), (true, true));
        assert_eq!(go(&mut e, LARGE, true, false), (false, true));
        assert_eq!(go(&mut e, LARGE, false, false), (true, false));
        // another rate alone changes nothing
        let slower = Config {
            bps: 200_000,
            ..LARGE
        };
        assert_eq!(go(&mut e, slower, false, false), (false, false));
    }

    #[test]
    fn the_card_takes_all_once_the_processor_was_too_slow() {
        let (mut e, _) = encoding();
        go(&mut e, LARGE, true, false);
        e.too_slow();
        assert!(!go(&mut e, SMALL, true, false).1, "it was the card");
        e.too_slow();
        assert_eq!(go(&mut e, SMALL, true, false), (true, true));
        assert!(!go(&mut e, SMALL, false, false).1);
    }

    #[test]
    fn the_processor_goes_on_after_the_card() {
        let (mut e, why) = encoding();
        go(&mut e, LARGE, true, false);
        go(&mut e, LARGE, true, false);
        let again = e.encode(&grey(LARGE), LARGE, terms(true), false);
        assert_eq!(again, Ok(Encoded::Again));
        assert_eq!(*why.borrow(), ["AV1: lost"]);
        assert_eq!(go(&mut e, LARGE, true, false), (true, false));
        // its own errors are told
        let none = Config { width: 0, ..SMALL };
        assert!(e.encode(&grey(none), none, terms(true), false).is_err());
        assert_eq!(why.borrow().len(), 1);
    }

    #[test]
    fn the_codec_follows_what_the_others_read() {
        let (mut e, _) = with_card(&[Codec::Hevc]);
        let mut go = |read: &[Codec], c, card| {
            let read = read.iter().copied().collect();
            let made = e.encode(&grey(c), c, Terms { read, card }, false);
            match made.unwrap() {
                Encoded::Frame(Some((_, what))) => what,
                _ => panic!("no frame"),
            }
        };
        let all = &Codec::ALL;
        assert_eq!(go(all, LARGE, true), (Codec::Hevc, true));
        assert_eq!(go(all, LARGE, true), (Codec::Hevc, false));
        // someone comes who only reads AV1, and leaves
        assert_eq!(go(&[Codec::Av1], LARGE, true), (Codec::Av1, true));
        assert_eq!(go(&[Codec::Av1], LARGE, true), (Codec::Av1, false));
        assert_eq!(go(all, LARGE, true), (Codec::Hevc, true));
        // a small one, unless someone does not read AV1
        assert_eq!(go(all, SMALL, true), (Codec::Av1, true));
        assert_eq!(go(&[Codec::Hevc], SMALL, true), (Codec::Hevc, true));
        assert_eq!(go(&[Codec::Hevc], SMALL, false), (Codec::Av1, true));
        assert_eq!(go(&[Codec::H264], SMALL, true), (Codec::Av1, false));
    }

    #[test]
    fn a_card_is_not_tried_for_nothing() {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let list = asked.clone();
        let card = move |c| {
            list.borrow_mut().push(c);
            None
        };
        let mut e = Encoding::on(card, |_, _| {});
        go(&mut e, SMALL, true, false);
        go(&mut e, LARGE, false, false);
        assert!(asked.borrow().is_empty());
        go(&mut e, LARGE, true, false);
        assert_eq!(*asked.borrow(), Codec::ALL);
    }
}
