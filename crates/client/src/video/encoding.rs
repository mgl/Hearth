//! The encoder of one of our videos: on the graphics card when it is worth
//! it, on the processor otherwise, and after the card failed.

use hearth_video::codec::{self, Config};
use hearth_video::hardware::{self, ENCODES, Open, worth_it};
use hearth_video::picture::I420;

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

/// What an encoder was made for: a size, a number of frames per second, and
/// the card or the processor.
type Made = ((u32, u32), u32, bool);

/// What became of a picture.
#[derive(Debug, PartialEq)]
pub enum Encoded {
    /// A frame, and whether it is a key frame; `None` if there is none for
    /// this picture.
    Frame(Option<(Vec<u8>, bool)>),
    /// The card failed: the processor is to take the same picture.
    Again,
}

pub struct Encoding {
    /// Opens an encoder on the card, if it works.
    card: Box<dyn Fn() -> Option<Open>>,
    give_up: Box<dyn Fn(&str)>,
    encoder: Option<(Encoder, Made)>,
    /// The processor was too slow for a format.
    slow: bool,
}

impl Encoding {
    pub fn new() -> Self {
        Self::on(|| ENCODES.ready(), |why| ENCODES.give_up(why))
    }

    fn on(card: impl Fn() -> Option<Open> + 'static, give_up: impl Fn(&str) + 'static) -> Self {
        Self {
            card: Box::new(card),
            give_up: Box::new(give_up),
            encoder: None,
            slow: false,
        }
    }

    /// One frame of this format, a key frame if it is the first or if `key`
    /// asks for it. On the card only if `allowed`.
    pub fn encode(
        &mut self,
        p: &I420,
        c: Config,
        allowed: bool,
        key: bool,
    ) -> Result<Encoded, String> {
        let card = match allowed && (self.slow || worth_it(&c)) {
            true => (self.card)(),
            false => None,
        };
        let on_card = card.is_some();
        match self.frame(p, c, card, key) {
            Err(e) if on_card => {
                (self.give_up)(&e);
                self.encoder = None;
                Ok(Encoded::Again)
            }
            made => made.map(Encoded::Frame),
        }
    }

    fn frame(
        &mut self,
        p: &I420,
        c: Config,
        card: Option<Open>,
        key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let made_for = ((c.width, c.height), c.fps, card.is_some());
        let encoder = match &mut self.encoder {
            Some((e, made)) if *made == made_for => e,
            other => {
                tracing::debug!(
                    "{:?}: {}x{}, {} frames/s, {} kb/s, {}",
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

    fn fake() -> Open {
        Arc::new(|c| {
            let fake = Fake(codec::Encoder::new(c)?, 0);
            Ok(hardware::Encoder::new(fake, c))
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

    /// With a card that works until it is given up, and why it was.
    fn encoding() -> (Encoding, Rc<RefCell<Vec<String>>>) {
        let why = Rc::new(RefCell::new(Vec::new()));
        let (lost, told) = (why.clone(), why.clone());
        let card = move || lost.borrow().is_empty().then(fake);
        let e = Encoding::on(card, move |e| told.borrow_mut().push(e.into()));
        (e, why)
    }

    /// Whether it was a key frame, and made by the card.
    fn go(e: &mut Encoding, c: Config, allowed: bool, key: bool) -> (bool, bool) {
        let made = e.encode(&grey(c), c, allowed, key).unwrap();
        let Encoded::Frame(Some((_, key))) = made else {
            panic!("no frame");
        };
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
        let again = e.encode(&grey(LARGE), LARGE, true, false);
        assert_eq!(again, Ok(Encoded::Again));
        assert_eq!(*why.borrow(), ["lost"]);
        assert_eq!(go(&mut e, LARGE, true, false), (true, false));
        // its own errors are told
        let none = Config { width: 0, ..SMALL };
        assert!(e.encode(&grey(none), none, true, false).is_err());
        assert_eq!(why.borrow().len(), 1);
    }
}
