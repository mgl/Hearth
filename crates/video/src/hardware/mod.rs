//! Video on the graphics card, to encode and to decode: Media Foundation on
//! Windows, VideoToolbox on macOS.
//!
//! There are many drivers, and some make frames that nobody can read. So the
//! first video starts on the processor while a thread of its own makes the
//! card encode a few pictures, and looks at them once decoded. The card is used
//! only if they are right, and no more after its first error. It decodes under
//! the same terms (see [`Player`]).
//!
//! We have a decoder of our own for AV1 only: the frames of the other codecs
//! are looked at with the card's, itself tried on a video made elsewhere.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "macos", windows)))]
mod none;
#[cfg(not(any(target_os = "macos", windows)))]
use none as platform;
mod bits;
mod decode;
mod film;
#[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
mod nal;
mod obu;

pub use bits::Sequence;
pub use decode::{DecodeWith, OpenDecoder, Player, WORTH_IT, check_decoder, decoders, start};
pub use film::{DecodeFilm, Film, OpenFilm, check_film, film_decoders};

use crate::codec::Config;
use crate::picture::{I420, Planes};
use crate::{Codec, Codecs, Source};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One way to encode with a card.
pub trait Backend {
    /// A frame, as the driver makes it.
    fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String>;
    fn set_rate(&mut self, bps: u32) -> Result<(), String>;
}

/// Opens an encoder.
pub type Open = Arc<dyn Fn(Config) -> Result<Encoder, String> + Send + Sync>;

/// What makes the driver's frames ready for others.
enum Stream {
    Av1(obu::Stream),
    Other(nal::Stream),
}

pub struct Encoder {
    backend: Box<dyn Backend>,
    stream: Stream,
    size: (u32, u32),
    bps: u32,
}

impl Encoder {
    pub fn new(backend: impl Backend + 'static, codec: Codec, c: Config) -> Self {
        Self {
            backend: Box::new(backend),
            stream: match codec {
                Codec::Av1 => Stream::Av1(obu::Stream::default()),
                other => Stream::Other(nal::Stream::new(other)),
            },
            size: (c.width, c.height),
            bps: c.bps,
        }
    }

    /// Change the bit rate, from the next frame on.
    pub fn set_rate(&mut self, bps: u32) -> Result<(), String> {
        // in steps of 5 %: some drivers start their rate control over
        if self.bps.abs_diff(bps) >= self.bps / 20 {
            self.backend.set_rate(bps)?;
            self.bps = bps;
        }
        Ok(())
    }

    /// One frame; whether it is a key frame, which `key` asks for. The first
    /// one always is.
    pub fn encode(&mut self, p: &I420, key: bool) -> Result<(Vec<u8>, bool), String> {
        assert_eq!((p.width, p.height), self.size);
        let (w, h) = (p.width as usize, p.height as usize);
        assert!(p.y.len() >= w * h && p.u.len() >= w * h / 4 && p.v.len() >= w * h / 4);
        let data = self.backend.encode(p, key)?;
        match &mut self.stream {
            Stream::Av1(s) => s.frame(&data),
            Stream::Other(s) => s.frame(&data),
        }
    }
}

enum State<T> {
    Unknown,
    /// Being tried.
    Trying,
    Works(T),
    /// There is none, or it failed.
    Useless,
    /// It failed at this time on a video, which may be all that was wrong:
    /// it is tried again [later](AGAIN).
    Failed(Instant),
}

/// How long a card that failed on a video is left alone.
const AGAIN: Duration = Duration::from_secs(600);

/// This machine's graphics card, for one of its uses and one codec: what opens
/// it.
pub struct Card<T: 'static> {
    state: Mutex<State<T>>,
    trial: Trial<T>,
}

/// What there is to try, and how.
struct Trial<T> {
    does: &'static str,
    codec: Codec,
    all: fn(Codec) -> Vec<(String, T)>,
    check: fn(Codec, &T) -> Result<(), String>,
}

static ENCODES: [Card<Open>; 3] = {
    const fn card(codec: Codec) -> Card<Open> {
        Card::new(Trial {
            does: "encodes",
            codec,
            all: encoders,
            check: |codec, open| check(codec, &**open),
        })
    }
    [card(Codec::Av1), card(Codec::Hevc), card(Codec::H264)]
};

static DECODES: [Card<OpenDecoder>; 3] = {
    const fn card(codec: Codec) -> Card<OpenDecoder> {
        Card::new(Trial {
            does: "decodes",
            codec,
            all: decoders,
            check: check_decoder,
        })
    }
    [card(Codec::Av1), card(Codec::Hevc), card(Codec::H264)]
};

static FILMS: [Card<OpenFilm>; 3] = {
    const fn card(codec: Codec) -> Card<OpenFilm> {
        Card::new(Trial {
            does: "plays files of",
            codec,
            all: film_decoders,
            check: check_film,
        })
    }
    [card(Codec::Av1), card(Codec::Hevc), card(Codec::H264)]
};

/// The card, to encode this.
pub fn encodes(codec: Codec) -> &'static Card<Open> {
    &ENCODES[codec as usize]
}

/// The card, to decode this.
pub fn decodes(codec: Codec) -> &'static Card<OpenDecoder> {
    &DECODES[codec as usize]
}

/// The card, to decode the files of this.
pub fn films(codec: Codec) -> &'static Card<OpenFilm> {
    &FILMS[codec as usize]
}

/// The codecs this machine reads: our own decoder's, and the card's if it may
/// be used. Like [`Card::works`], it never waits.
pub fn reads(card: bool) -> Codecs {
    let read = |c: &Codec| *c == Codec::Av1 || card && decodes(*c).works();
    Codec::ALL.into_iter().filter(read).collect()
}

impl<T: Clone + Send> Card<T> {
    const fn new(trial: Trial<T>) -> Self {
        Self {
            state: Mutex::new(State::Unknown),
            trial,
        }
    }

    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the card can be used. Never waits: the first call starts to
    /// try it, and those that follow know more.
    pub fn works(&'static self) -> bool {
        self.works_at(Instant::now())
    }

    fn works_at(&'static self, now: Instant) -> bool {
        let mut state = self.state();
        if matches!(*state, State::Failed(at) if now.saturating_duration_since(at) >= AGAIN) {
            *state = State::Unknown;
        }
        if matches!(*state, State::Unknown) {
            *state = State::Trying;
            let tried = std::thread::Builder::new()
                .name("hearth-card".into())
                .spawn(|| self.try_all((self.trial.all)(self.trial.codec)));
            if tried.is_err() {
                *state = State::Useless;
            }
        }
        matches!(*state, State::Works(_))
    }

    /// Keeps the first that works.
    fn try_all(&self, all: Vec<(String, T)>) {
        let Trial {
            does, codec, check, ..
        } = self.trial;
        for (name, open) in all {
            match check(codec, &open) {
                Ok(()) => {
                    tracing::info!("video: {name} {does} {codec}");
                    *self.state() = State::Works(open);
                    return;
                }
                Err(e) => tracing::info!("video: {name} not used for {codec}: {e}"),
            }
        }
        *self.state() = State::Useless;
    }

    /// What opens it, once [it works](Self::works).
    pub fn ready(&'static self) -> Option<T> {
        self.works().then(|| self.opener()).flatten()
    }

    /// What opens it, if it works, once that is known: waits for it, but no
    /// longer than that.
    pub fn wait(&'static self, most: Duration) -> Option<T> {
        let start = Instant::now();
        while !self.works() && matches!(*self.state(), State::Trying) && start.elapsed() < most {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.opener()
    }

    /// What opens it, if it works.
    fn opener(&self) -> Option<T> {
        match &*self.state() {
            State::Works(open) => Some(open.clone()),
            _ => None,
        }
    }

    /// It failed: not used any more.
    pub fn give_up(&self, why: &str) {
        tracing::warn!(
            "video: the card {} no more {}: {why}",
            self.trial.does,
            self.trial.codec
        );
        *self.state() = State::Useless;
    }

    /// It failed on a video someone sends, which may be made to: not used
    /// for a while, then tried again.
    pub fn failed(&self, why: &str) {
        self.failed_at(why, Instant::now());
    }

    fn failed_at(&self, why: &str, now: Instant) {
        tracing::warn!(
            "video: the card {} no more {} for a while: {why}",
            self.trial.does,
            self.trial.codec
        );
        *self.state() = State::Failed(now);
    }
}

#[cfg(test)]
impl Card<Open> {
    fn open(&self, c: Config) -> Result<Encoder, String> {
        let open = self.opener().ok_or("the graphics card is not used")?;
        open(c)
    }
}

pub const CHECKED: Config = Config {
    source: Source::Camera,
    width: 1280,
    height: 720,
    fps: 30,
    bps: 1_500_000,
};
/// A key frame is asked for here.
pub const KEY_AT: u32 = 6;
pub const FRAMES: u32 = 10;
/// Least likeness of a picture to what was encoded, in dB: a right one has 35
/// and more, one with a wrong band or wrong colors 25 at most.
const LIKE: f64 = 28.0;

/// The encoders of this machine's cards, by name, the best first.
pub fn encoders(codec: Codec) -> Vec<(String, Open)> {
    platform::encoders(codec)
}

/// Whether each picture makes a frame at once, which reads as that picture;
/// also from the second key frame on, as those who come late do.
pub fn check(codec: Codec, open: &dyn Fn(Config) -> Result<Encoder, String>) -> Result<(), String> {
    let reads = match codec {
        Codec::Av1 => None,
        other => {
            let right = |(_, open): &(_, OpenDecoder)| check_decoder(other, open).is_ok();
            let found = decoders(other).into_iter().find(right);
            Some(found.ok_or("nothing here to look at its frames with")?.1)
        }
    };
    check_with(codec, open, reads.as_ref())
}

fn check_with(
    codec: Codec,
    open: &dyn Fn(Config) -> Result<Encoder, String>,
    reads: Option<&OpenDecoder>,
) -> Result<(), String> {
    let mut encoder = open(CHECKED)?;
    let (mut all, mut late) = (Player::default(), None);
    for n in 0..FRAMES {
        if n == KEY_AT {
            encoder.set_rate(CHECKED.bps / 2)?;
            late = Some(Player::default());
        }
        let picture = scene(n);
        let (frame, key) = encoder.encode(&picture, n == KEY_AT)?;
        if key != (n == 0 || n == KEY_AT) {
            return Err(format!("frame {n}: key frame: {key}"));
        }
        for d in [Some(&mut all), late.as_mut()].into_iter().flatten() {
            let mut seen = Vec::new();
            d.decode(codec, &frame, reads, |p| seen.push(likeness(&picture, p)))?;
            match seen[..] {
                [db] if db >= LIKE => {}
                _ => return Err(format!("frame {n}: looks like {seen:.0?} dB")),
            }
        }
    }
    Ok(())
}

/// What cards are tried with: bars and a gradient, which move, in all colors.
pub fn scene(n: u32) -> I420 {
    let (w, h) = (CHECKED.width, CHECKED.height);
    let plane = |w: u32, h: u32, f: &dyn Fn(u32, u32) -> u32| -> Vec<u8> {
        let rows = (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        rows.map(|(x, y)| f(x, y) as u8).collect()
    };
    let bar = |x: u32, y: u32| ((x + 4 * n) / 64).is_multiple_of(4) && (y / 48).is_multiple_of(3);
    I420 {
        width: w,
        height: h,
        y: plane(w, h, &|x, y| {
            if bar(x, y) { 220 } else { 40 + (x + y) / 16 }
        }),
        u: plane(w / 2, h / 2, &|x, _| 60 + x / 5),
        v: plane(w / 2, h / 2, &|_, y| 200 - y / 3),
    }
}

/// In dB, of the least alike of the three planes; 0 for another size, or
/// other colors.
fn likeness(a: &I420, b: Planes) -> f64 {
    let ours = a.planes();
    if (b.width, b.height, b.colors) != (a.width, a.height, ours.colors) {
        return 0.0;
    }
    let (w, h) = (a.width as usize, a.height as usize);
    let plane = |a: &[u8], b: &[u8], stride: usize, w: usize, h: usize| {
        let rows = a.chunks_exact(w).zip(b.chunks(stride)).take(h);
        let sum: u64 = rows
            .flat_map(|(a, b)| a.iter().zip(b))
            .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
            .sum();
        let mean = sum as f64 / (w * h) as f64;
        10.0 * (255.0 * 255.0 / mean.max(0.01)).log10()
    };
    plane(&a.y, b.y, b.y_stride, w, h)
        .min(plane(&a.u, b.u, b.uv_stride, w / 2, h / 2))
        .min(plane(&a.v, b.v, b.uv_stride, w / 2, h / 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    /// A card whose driver has a flaw.
    #[derive(Clone, Copy, PartialEq)]
    enum Flaw {
        None,
        NoKeyFrame,
        TooManyKeyFrames,
        /// Red for blue.
        Colors,
        NoSuchSize,
        FailsLater,
        NoOtherRate,
    }

    struct Fake {
        encoder: codec::Encoder,
        flaw: Flaw,
        n: u32,
    }

    impl Backend for Fake {
        fn encode(&mut self, p: &I420, key: bool) -> Result<Vec<u8>, String> {
            self.n += 1;
            let mut p = p.clone();
            let key = match self.flaw {
                Flaw::NoKeyFrame => false,
                Flaw::TooManyKeyFrames => true,
                Flaw::FailsLater if self.n == 9 => return Err("lost".into()),
                _ => key,
            };
            if self.flaw == Flaw::Colors {
                std::mem::swap(&mut p.u, &mut p.v);
            }
            let made = self.encoder.encode(&p, key)?;
            Ok(made.ok_or("skipped")?.0)
        }

        fn set_rate(&mut self, bps: u32) -> Result<(), String> {
            self.encoder.set_rate(bps);
            match self.flaw {
                Flaw::None if (self.n, bps) != (KEY_AT, 750_000) => Err("unexpected".into()),
                Flaw::NoOtherRate => Err("refused".into()),
                _ => Ok(()),
            }
        }
    }

    fn fake(flaw: Flaw) -> Open {
        Arc::new(move |c: Config| {
            if flaw == Flaw::NoSuchSize {
                return Err("too large".into());
            }
            let encoder = codec::Encoder::new(c)?;
            Ok(Encoder::new(
                Fake {
                    encoder,
                    flaw,
                    n: 0,
                },
                Codec::Av1,
                c,
            ))
        })
    }

    #[test]
    fn the_scene_has_bars_that_move_over_a_gradient() {
        let luma = |n: u32, x: usize, y: usize| scene(n).y[y * 1280 + x];
        // a bar of 64 by 48, every 256 and every 144
        for (x, y, is) in [
            (0, 0, 220),
            (63, 47, 220),
            (64, 0, 44),
            (0, 48, 43),
            (256, 144, 220),
            (255, 0, 55),
            (1279, 719, 164),
        ] {
            assert_eq!(luma(0, x, y), is, "{x} {y}");
        }
        // to the left, by 4 a picture
        assert_eq!([luma(1, 59, 0), luma(1, 60, 0)], [220, 43]);
        assert_eq!([luma(3, 51, 0), luma(3, 52, 0)], [220, 43]);
        let at = scene(0);
        assert_eq!(
            [at.y.len(), at.u.len(), at.v.len()],
            [921_600, 230_400, 230_400]
        );
        assert_eq!([at.u[0], at.u[639]], [60, 187]);
        assert_eq!([at.v[0], at.v[359 * 640]], [200, 81]);
    }

    #[test]
    fn a_card_is_used_only_if_its_frames_are_right() {
        assert_eq!(check(Codec::Av1, &*fake(Flaw::None)), Ok(()));
        for (flaw, why) in [
            (Flaw::NoKeyFrame, "frame 6: key frame: false"),
            (Flaw::TooManyKeyFrames, "frame 1: key frame: true"),
            (Flaw::Colors, "frame 0: looks like"),
            (Flaw::NoSuchSize, "too large"),
            (Flaw::FailsLater, "lost"),
            (Flaw::NoOtherRate, "refused"),
        ] {
            let e = check(Codec::Av1, &*fake(flaw)).unwrap_err();
            assert!(e.starts_with(why), "{e}");
        }
    }

    fn trying() -> Card<Open> {
        let card = Card::new(Trial {
            does: "encodes",
            codec: Codec::Av1,
            all: |_| Vec::new(),
            check: |codec, open: &Open| check(codec, &**open),
        });
        *card.state() = State::Trying;
        card
    }

    #[test]
    fn the_first_that_works_until_it_fails() {
        let c = Config {
            width: 320,
            height: 180,
            ..CHECKED
        };
        let card = trying();
        assert!(card.open(c).is_err());
        let all = [Flaw::NoSuchSize, Flaw::None, Flaw::FailsLater];
        card.try_all(all.map(|f| (String::new(), fake(f))).into());
        let mut e = card.open(c).unwrap();
        let black = I420 {
            width: 320,
            height: 180,
            y: vec![16; 320 * 180],
            u: vec![128; 160 * 90],
            v: vec![128; 160 * 90],
        };
        for n in 0..12 {
            assert_eq!(e.encode(&black, false).unwrap().1, n == 0);
        }
        card.give_up("a test");
        assert!(card.open(c).is_err());
        let card = trying();
        card.try_all(vec![(String::new(), fake(Flaw::Colors))]);
        assert!(card.open(c).is_err());
    }

    #[test]
    fn a_card_is_ready_once_it_was_tried() {
        static CARD: Card<Open> = Card::new(Trial {
            does: "encodes",
            codec: Codec::Av1,
            all: |_| vec![(String::new(), fake(Flaw::None))],
            check: |_, _| Ok(()),
        });
        assert!(CARD.ready().is_none(), "not known yet");
        for _ in 0..600 {
            if CARD.works() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(CARD.works() && CARD.ready().is_some());
        CARD.give_up("a test");
        assert!(!CARD.works() && CARD.ready().is_none());
    }

    #[test]
    fn who_waits_for_a_card_waits_for_its_trial_but_not_too_long() {
        // on its own thread: it might never come back
        let wait = |all: fn(Codec) -> Vec<(String, Open)>, most| {
            let card: &'static Card<Open> = Box::leak(Box::new(Card::new(Trial {
                does: "encodes",
                codec: Codec::Av1,
                all,
                check: |_, _| Ok(()),
            })));
            let (say, said) = std::sync::mpsc::channel();
            std::thread::spawn(move || say.send(card.wait(most).is_some()));
            said.recv_timeout(Duration::from_secs(20)).ok()
        };
        let soon = Duration::from_millis(100);
        let long = Duration::from_secs(3600);
        let slow = |_| {
            std::thread::sleep(Duration::from_millis(1500));
            vec![(String::new(), fake(Flaw::None))]
        };
        assert_eq!(wait(slow, long), Some(true));
        assert_eq!(wait(slow, soon), Some(false));
        let none = |_| {
            std::thread::sleep(Duration::from_millis(300));
            Vec::new()
        };
        assert_eq!(wait(none, long), Some(false));
    }

    #[test]
    fn a_card_that_failed_on_a_video_is_tried_again_later() {
        static CARD: Card<Open> = Card::new(Trial {
            does: "encodes",
            codec: Codec::Av1,
            all: |_| vec![(String::new(), fake(Flaw::None))],
            check: |_, _| Ok(()),
        });
        let tried = || {
            for _ in 0..600 {
                if CARD.works() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            CARD.works()
        };
        assert!(tried());
        CARD.failed("a test");
        assert!(!CARD.works() && CARD.ready().is_none());
        let at = Instant::now();
        CARD.failed_at("a test", at);
        assert!(!CARD.works_at(at + AGAIN - Duration::from_millis(1)));
        assert!(matches!(*CARD.state(), State::Failed(_)), "not yet");
        assert!(!CARD.works_at(at - AGAIN), "a clock that went back");
        assert!(matches!(*CARD.state(), State::Failed(_)));
        CARD.works_at(at + AGAIN);
        assert!(!matches!(*CARD.state(), State::Failed(_)));
        assert!(tried(), "it is tried as the first time");
    }

    /// With a card or without, as on CI. When its trials end is not known:
    /// the first question starts them all.
    #[test]
    fn this_machines_card_is_what_its_trials_say() {
        assert!(reads(true).has(Codec::Av1), "whatever the card does");
        for codec in Codec::ALL {
            let (encodes, decodes) = (encodes(codec), decodes(codec));
            // starts them, if nothing did
            let _ = (encodes.works(), decodes.works());
            let trying = || {
                matches!(*encodes.state(), State::Trying)
                    || matches!(*decodes.state(), State::Trying)
            };
            for _ in 0..600 {
                if !trying() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(!trying());
            assert_eq!(encodes.works(), encodes.open(CHECKED).is_ok());
            assert_eq!(decodes.works(), decodes.opener().is_some());
            let read = codec == Codec::Av1 || decodes.works();
            assert_eq!(reads(true).has(codec), read);
        }
        assert_eq!(reads(false), Codecs::AV1);
    }

    #[test]
    fn small_changes_of_the_rate_are_left_out() {
        struct Rates(Arc<Mutex<Vec<u32>>>);
        impl Backend for Rates {
            fn encode(&mut self, _: &I420, _: bool) -> Result<Vec<u8>, String> {
                Err("not here".into())
            }
            fn set_rate(&mut self, bps: u32) -> Result<(), String> {
                self.0.lock().unwrap().push(bps);
                Ok(())
            }
        }
        let set = Arc::new(Mutex::new(Vec::new()));
        let c = Config {
            bps: 1000,
            ..CHECKED
        };
        let mut e = Encoder::new(Rates(set.clone()), Codec::Av1, c);
        for bps in [1000, 1049, 951, 1050, 1000, 990, 500] {
            e.set_rate(bps).unwrap();
        }
        assert_eq!(*set.lock().unwrap(), [1050, 990, 500]);
    }

    #[test]
    fn likeness_counts_every_plane_and_the_colors() {
        let a = scene(0);
        assert!(likeness(&a, a.planes()) > 60.0);
        assert!(likeness(&a, scene(9).planes()) < LIKE);
        for plane in 0..3 {
            let mut b = a.clone();
            let planes = [&mut b.y, &mut b.u, &mut b.v];
            for p in planes.into_iter().nth(plane).unwrap() {
                *p += 16;
            }
            // 20 log 255/16
            let db = likeness(&a, b.planes());
            assert!((24.0..24.1).contains(&db), "{db}");
        }
        let mut p = a.planes();
        p.colors.full = true;
        assert_eq!(likeness(&a, p), 0.0);
        let mut p = a.planes();
        p.width -= 1;
        assert_eq!(likeness(&a, p), 0.0);
    }
}
