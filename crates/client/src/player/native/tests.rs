use super::*;
use hearth_video::hardware::DecodeFilm;
use hearth_video::picture::{I420, Planes};
use std::cmp::Reverse;
use std::sync::atomic::{AtomicU32, Ordering};

fn sample(name: &str) -> Arc<Vec<u8>> {
    let path = format!("{}/src/player/samples/{name}", env!("CARGO_MANIFEST_DIR"));
    Arc::new(std::fs::read(path).unwrap())
}

/// No graphics card.
fn none() -> Cards {
    Box::new(|_, _| None)
}

fn open(data: Arc<Vec<u8>>) -> Result<Reader, Unplayable> {
    Reader::open(data, &none())
}

/// The pictures of a sample get lighter: when they show, and their light.
fn pictures(r: &mut Reader) -> Vec<(u64, u8)> {
    let items = std::iter::from_fn(|| r.next()).flatten();
    let pictures = items.filter_map(|i| match i {
        Item::Picture(p) => Some((p.at_ms, p.picture().bgra[0])),
        Item::Sound(_) | Item::Early(_) => None,
    });
    pictures.collect()
}

/// Until when there is sound, and how loud it gets.
fn sound(r: &mut Reader) -> (u64, u64, f32) {
    let (mut from, mut to, mut loud) = (u64::MAX, 0, 0f32);
    for i in std::iter::from_fn(|| r.next()).flatten() {
        if let Item::Sound(s) = i {
            from = from.min(s.at_ms);
            to = to.max(s.at_ms + s.data.len() as u64 * 1000 / u64::from(s.rate));
            loud = s.data.iter().flatten().fold(loud, |l, s| l.max(s.abs()));
        }
    }
    (from, to, loud)
}

/// The light that picture `n` was made with.
fn light(n: usize) -> u8 {
    ((20. + 10. * n as f32 - 16.) * 255. / 219.) as u8
}

#[test]
fn every_picture_shows_in_its_turn() {
    for (name, with_sound) in [("h264.mp4", true), ("av1.webm", true), ("av1.mp4", false)] {
        let mut r = open(sample(name)).unwrap();
        assert_eq!(r.info.size, Some((96, 64)), "{name}");
        assert_eq!(r.info.sound, with_sound);
        assert!(
            r.info.duration_ms.abs_diff(2000) < 60,
            "{name} {:?}",
            r.info
        );
        let seen = pictures(&mut r);
        assert_eq!(seen.len(), 20, "{name}");
        for (n, (at, l)) in seen.iter().enumerate() {
            assert!(at.abs_diff(n as u64 * 100) < 9, "{name} {n} at {at}");
            assert!(l.abs_diff(light(n)) < 6, "{name} {n}: {l}");
        }
    }
}

#[test]
fn a_search_starts_at_the_picture_asked_for() {
    for name in ["h264.mp4", "av1.webm", "av1.mp4"] {
        let mut r = open(sample(name)).unwrap();
        r.next();
        for (to, first) in [(1550, 16), (300, 3), (0, 0), (1000, 10)] {
            r.seek(to);
            let seen = pictures(&mut r);
            assert_eq!(seen.len(), 20 - first, "{name} from {to}");
            assert!(seen[0].1.abs_diff(light(first)) < 6, "{name} from {to}");
        }
    }
}

#[test]
fn sounds_are_read_from_anywhere_to_their_end() {
    let all = [
        "sound.mp3",
        "vorbis.ogg",
        "opus.ogg",
        "sound.wav",
        "sound.m4a",
        "h264.mp4",
    ];
    for name in all {
        let mut r = open(sample(name)).unwrap();
        assert_eq!(r.info.size.is_some(), name == "h264.mp4");
        assert!(
            r.info.duration_ms.abs_diff(2000) < 100,
            "{name} {:?}",
            r.info
        );
        let (from, to, loud) = sound(&mut r);
        assert!(from < 60 && to.abs_diff(2000) < 100, "{name} {from} {to}");
        assert!((0.05..0.3).contains(&loud), "{name} {loud}");
        r.seek(1500);
        let (from, to, _) = sound(&mut r);
        assert!(
            from.abs_diff(1500) < 60 && to.abs_diff(2000) < 100,
            "{name} {from} {to}"
        );
    }
}

#[test]
fn a_video_held_upright_shows_so() {
    let mut r = open(sample("held.mp4")).unwrap();
    assert_eq!(r.info.size, Some((64, 96)));
    let Some(Item::Picture(p)) = std::iter::from_fn(|| r.next()).flatten().next() else {
        panic!("no picture");
    };
    let p = p.picture();
    assert_eq!((p.width, p.height), (64, 96));
}

#[test]
fn what_cannot_be_played_says_why() {
    let why = |data: Vec<u8>| open(Arc::new(data)).err();
    let vp9 = why(sample("vp9.webm").to_vec());
    assert_eq!(vp9, Some(Unplayable::Codec("VP9".into())));
    for broken in [&b""[..], b"no video at all", &[0; 5000]] {
        assert!(matches!(why(broken.to_vec()), Some(Unplayable::Broken(_))));
    }
}

/// A card that decodes with our decoders, and gives the pictures late, each two
/// in the wrong order. It fails at this frame.
struct Fake {
    ours: reader::Ours,
    late: Vec<(I420, u64)>,
    ready: VecDeque<(I420, u64)>,
    next: Option<(I420, u64)>,
    given: u32,
    fails_at: u32,
}

impl DecodeFilm for Fake {
    fn give(&mut self, frame: &[u8], at: u64) -> Result<(), String> {
        self.given += 1;
        if self.given == self.fails_at {
            return Err("lost".into());
        }
        self.ours.times.push(Reverse(at));
        let late = &mut self.late;
        self.ours
            .decode(frame, &mut |p, at| late.push(owned(p, at)))?;
        if self.late.len() > 1 {
            self.ready.extend(self.late.drain(..).rev());
        }
        Ok(())
    }

    fn next(&mut self) -> Result<Option<u64>, String> {
        self.next = self.ready.pop_front();
        Ok(self.next.as_ref().map(|(_, at)| *at))
    }

    fn copy(&mut self, to: &mut I420) -> Result<(), String> {
        *to = self.next.take().ok_or("no picture")?.0;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        let late = &mut self.late;
        self.ours.finish(&mut |p, at| late.push(owned(p, at)));
        self.ready.extend(self.late.drain(..).rev());
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.late.clear();
        self.ours = reader::Ours::new(self.ours.codec()).map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
}

fn owned(p: Planes, at: u64) -> (I420, u64) {
    let rows = |plane: &[u8], stride: usize, w: u32| -> Vec<u8> {
        let rows = plane.chunks(stride).take((p.height * w / p.width) as usize);
        rows.flat_map(|r| &r[..w as usize]).copied().collect()
    };
    let made = I420 {
        width: p.width,
        height: p.height,
        y: rows(p.y, p.y_stride, p.width),
        u: rows(p.u, p.uv_stride, p.width / 2),
        v: rows(p.v, p.uv_stride, p.width / 2),
    };
    (made, at)
}

/// How many decoders it opened, too.
fn card(fails_at: u32) -> (Cards, Arc<AtomicU32>) {
    let opened = Arc::new(AtomicU32::new(0));
    let count = opened.clone();
    let cards = move |codec, _| {
        let count = count.clone();
        let open = move |s: &hardware::Sequence| {
            assert_eq!((s.codec, s.width, s.height), (codec, 96, 64));
            count.fetch_add(1, Ordering::Relaxed);
            let ours = reader::Ours::new(codec).map_err(|e| format!("{e:?}"))?;
            Ok(Box::new(Fake {
                ours,
                late: Vec::new(),
                ready: VecDeque::new(),
                next: None,
                given: 0,
                fails_at,
            }) as Box<dyn DecodeFilm>)
        };
        Some(Arc::new(open) as hardware::OpenFilm)
    };
    (Box::new(cards), opened)
}

#[test]
fn a_card_shows_the_same_pictures_and_when_it_fails_none_is_lost() {
    for name in ["h264.mp4", "av1.webm", "av1.mp4"] {
        let expected = pictures(&mut open(sample(name)).unwrap());
        // the last one: when it has finished
        for fails_at in [0, 1, 2, 9, 20] {
            let (cards, opened) = card(fails_at);
            let mut r = Reader::open(sample(name), &cards).unwrap();
            let seen = pictures(&mut r);
            assert_eq!(seen, expected, "{name}, lost at {fails_at}");
            assert_eq!(opened.load(Ordering::Relaxed), 1, "{name}");
            assert_eq!(r.on_card(), fails_at == 0, "{name}, lost at {fails_at}");
            // again, from there
            for (to, first) in [(1550, 16), (300, 3)] {
                r.seek(to);
                assert_eq!(pictures(&mut r), expected[first..], "{name} from {to}");
            }
        }
    }
}

#[test]
fn a_slow_search_shows_where_it_is() {
    for (name, on_card) in [("h264.mp4", false), ("h264.mp4", true), ("av1.webm", false)] {
        let cards = if on_card { card(0).0 } else { none() };
        let mut r = Reader::open(sample(name), &cards).unwrap();
        let (never, at_once) = (Duration::from_secs(3600), Duration::ZERO);
        for (slow, to, shows) in [
            (at_once, 1850, true),
            (never, 1850, false),
            (at_once, 300, false),
            (at_once, 1100, false),
        ] {
            r.slow = slow;
            r.seek(to);
            let items = std::iter::from_fn(|| r.next()).flatten();
            let early = items.take_while(|i| !matches!(i, Item::Picture(_)));
            let early = early.filter(|i| matches!(i, Item::Early(_))).count();
            assert_eq!(early > 0, shows, "{name} to {to}");
        }
    }
}

#[test]
fn the_first_picture_does_not_wait_for_the_card() {
    for name in ["h264.mp4", "av1.webm"] {
        let (cards, opened) = card(0);
        let mut r = Reader::open(sample(name), &cards).unwrap();
        let mut first = std::iter::from_fn(|| r.next()).flatten();
        let first = first.find(|i| !matches!(i, Item::Sound(_)));
        assert_eq!(opened.load(Ordering::Relaxed), 0, "{name}");
        let Some(Item::Early(p)) = first else {
            panic!("{name}: no picture");
        };
        let expected = pictures(&mut open(sample(name)).unwrap());
        assert_eq!((p.at_ms, p.picture().bgra[0]), expected[0], "{name}");
        assert_eq!(pictures(&mut r), expected, "{name}");
    }
}

#[test]
fn what_is_late_is_left_out_but_for_one_now_and_then() {
    for name in ["h264.mp4", "av1.webm"] {
        let mut r = open(sample(name)).unwrap();
        r.late = (1000, 1000);
        let seen = pictures(&mut r);
        let late = seen.iter().filter(|(at, _)| *at < 1000).count();
        // all of it takes much less than a second
        assert!((1..5).contains(&late), "{name}: {late}");
        let on_time = seen.iter().filter(|(at, _)| *at >= 1000);
        assert_eq!(on_time.count(), 10, "{name}");
    }
}

#[test]
fn a_card_that_fails_repeats_no_sound() {
    let sounds = |cards: &Cards| {
        let mut r = Reader::open(sample("h264.mp4"), cards).unwrap();
        r.seek(500);
        let items = std::iter::from_fn(|| r.next()).flatten();
        let sounds = items.filter_map(|i| match i {
            Item::Sound(s) => Some(s.data.len()),
            Item::Picture(_) | Item::Early(_) => None,
        });
        sounds.sum::<usize>()
    };
    let (whole, lost) = (sounds(&none()), sounds(&card(12).0));
    // times are in milliseconds, samples are not
    assert!(whole.abs_diff(lost) < 100, "{whole} {lost}");
}

#[test]
fn hevc_is_for_a_card_only() {
    let hevc = Some(Unplayable::Codec("HEVC".into()));
    assert_eq!(open(sample("hevc.mp4")).err(), hevc);
    // what it gets starts with a key frame and its settings
    let (cards, opened) = card(0);
    let mut r = Reader::open(sample("hevc.mp4"), &cards).unwrap();
    assert!(r.on_card() && r.info.size == Some((96, 64)));
    // this one has no decoder: that is the end of it
    assert_eq!(pictures(&mut r), []);
    assert_eq!(opened.load(Ordering::Relaxed), 1);
    assert_eq!(r.failed, hevc);
}

#[test]
fn a_player_says_why_it_stops_before_the_end() {
    let start = |name, cards| {
        let no_device = |_| anyhow::bail!("no device");
        Player::start(sample(name), cards, no_device).unwrap()
    };
    // its card gives up, and nothing else decodes it
    let p = start("hevc.mp4", card(0).0);
    let since = Instant::now();
    while p.failed().is_none() && since.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(p.failed(), Some(Unplayable::Codec("HEVC".into())));
    assert!(!p.at().over);
    // another decoder goes on
    let p = start("h264.mp4", card(2).0);
    until(&p, "h264.mp4", |at| at.over);
    assert_eq!(p.failed(), None);
}

#[test]
fn a_video_that_is_over_gets_larger_too() {
    let no_device = |_| anyhow::bail!("no device");
    let p = Player::start(sample("h264.mp4"), none(), no_device).unwrap();
    p.within((32, 32));
    let end = until(&p, "the end", |at| at.over);
    let small = p.picture().unwrap();
    p.within((96, 96));
    let since = Instant::now();
    let large = loop {
        assert!(since.elapsed() < Duration::from_secs(20));
        if let Some(large) = p.picture() {
            break large;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!((small.width, large.width), (32, 96));
    assert!(small.bgra[0].abs_diff(large.bgra[0]) < 5, "the same one");
    assert_eq!(p.at(), end);
}

/// None may stop the app, whatever a file holds.
#[test]
fn a_file_that_is_cut_or_changed_stops_nothing() {
    for name in ["h264.mp4", "av1.webm", "sound.mp3", "vorbis.ogg"] {
        let whole = sample(name);
        for i in 0..24 {
            let mut data = whole.to_vec();
            let at = data.len() * (i + 1) / 25;
            match i % 2 {
                0 => data.truncate(at),
                _ => data[at..].iter_mut().step_by(97).for_each(|b| *b ^= 0x55),
            }
            let cards = if i % 3 == 0 { card(0).0 } else { none() };
            if let Ok(mut r) = Reader::open(Arc::new(data), &cards) {
                r.seek(700);
                assert!(std::iter::from_fn(|| r.next()).count() < 10_000);
            }
        }
    }
}

#[test]
fn a_video_without_pictures_does_not_go_on_with_its_sound() {
    let whole = sample("h264.mp4");
    let mut r = open(whole.clone()).unwrap();
    let mut packets = Vec::new();
    while let Some(p) = r.packet() {
        packets.push(p);
    }
    let (video, sound): (Vec<_>, Vec<_>) = packets.into_iter().partition(|(is_video, _)| *is_video);
    let spoil = |packets: &[(bool, Box<[u8]>)]| {
        let mut data = whole.to_vec();
        for (_, p) in packets {
            let at = data.windows(p.len()).position(|w| w == &p[..]).unwrap();
            data[at..at + p.len()].fill(0xFF);
        }
        open(Arc::new(data)).unwrap()
    };
    let mut r = spoil(&sound);
    assert_eq!(pictures(&mut r).len(), video.len());
    assert_eq!(r.failed, None);
    let mut r = spoil(&video);
    assert_eq!(pictures(&mut r), []);
    assert!(matches!(r.failed, Some(Unplayable::Broken(_))));
}

/// Plays as a device would, in no hurry.
fn device(rate: u32) -> impl FnOnce(sound::Queue) -> anyhow::Result<Output> + Send {
    move |queue| {
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut done = 0;
            while Arc::strong_count(&queue) > 1 {
                std::thread::sleep(Duration::from_millis(10));
                let due = (start.elapsed().as_secs_f64() * f64::from(rate)) as u64;
                let mut q = queue.lock();
                (done..due).for_each(|_| _ = q.take());
                done = due;
            }
        });
        Ok(Output::fake(rate))
    }
}

fn until(p: &Player, what: &str, f: impl Fn(At) -> bool) -> At {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if f(p.at()) {
            return p.at();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what}: {:?}", p.at());
}

#[test]
fn a_player_plays_stops_searches_and_ends() {
    for (name, rate) in [
        ("h264.mp4", Some(48_000)),
        ("h264.mp4", None),
        ("av1.mp4", None),
        ("sound.mp3", Some(44_100)),
        ("sound.mp3", None),
    ] {
        let started = Instant::now();
        let p = match rate {
            Some(rate) => Player::start(sample(name), none(), device(rate)),
            None => Player::start(sample(name), none(), |_| anyhow::bail!("no device")),
        };
        let p = p.unwrap();
        until(&p, name, |at| at.ms > 300);
        let has_pictures = p.info.size.is_some();
        assert_eq!(p.picture().is_some(), has_pictures, "{name}");
        p.play(false);
        let at = until(&p, name, |at| !at.playing);
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(p.at(), at, "{name} is stopped");
        p.picture();
        p.seek(1200);
        until(&p, name, |at| at.ms == 1200 && !at.playing);
        if has_pictures {
            let light_there = p.picture().unwrap().bgra[0];
            assert!(light_there.abs_diff(light(12)) < 6, "{name}: {light_there}");
        }
        p.play(true);
        let at = until(&p, name, |at| at.over);
        assert!(!at.playing && at.ms >= 1900, "{name} {at:?}");
        assert!(
            started.elapsed() > Duration::from_millis(900),
            "{name}: too fast"
        );
        // again, from the start
        p.play(true);
        let at = until(&p, name, |at| at.playing && at.ms > 0);
        assert!(at.ms < 1500 && !at.over, "{name} {at:?}");
        let changes = p.changes();
        drop(p);
        let end = Instant::now();
        while !changes.is_closed() && end.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(changes.is_closed(), "{name}: its thread goes on");
    }
}
