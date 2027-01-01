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

/// What is left of a file, which has an end.
fn items(r: &mut Reader) -> impl Iterator<Item = Item> {
    let mut turns = 0..10_000;
    let next = std::iter::from_fn(move || {
        assert!(turns.next().is_some(), "it never ends");
        r.next()
    });
    next.flatten()
}

/// The pictures of a sample get lighter: when they show, and their light.
fn pictures(r: &mut Reader) -> Vec<(u64, u8)> {
    let pictures = items(r).filter_map(|i| match i {
        Item::Picture(p) => Some((p.at_ms, p.picture().bgra[0])),
        Item::Sound(_) | Item::Early(_) => None,
    });
    pictures.collect()
}

/// Until when there is sound, and how loud it gets.
fn sound(r: &mut Reader) -> (u64, u64, f32) {
    let (mut from, mut to, mut loud) = (u64::MAX, 0, 0f32);
    for i in items(r) {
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
    let Some(Item::Picture(p)) = items(&mut r).next() else {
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
            (at_once, 500, false),
            (at_once, 1100, false),
        ] {
            r.slow = slow;
            r.seek(to);
            let items = items(&mut r);
            let early = items.take_while(|i| !matches!(i, Item::Picture(_)));
            let early = early.filter(|i| matches!(i, Item::Early(_))).count();
            assert_eq!(early > 0, shows, "{name} to {to}");
            // four could
            assert!(early < 4, "{name} to {to}: now and then");
        }
    }
}

#[test]
fn the_first_picture_does_not_wait_for_the_card() {
    for name in ["h264.mp4", "av1.webm"] {
        let (cards, opened) = card(0);
        let mut r = Reader::open(sample(name), &cards).unwrap();
        let first = items(&mut r).find(|i| !matches!(i, Item::Sound(_)));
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
        let items = items(&mut r);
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
                assert!(items(&mut r).count() < 10_000);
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
    let (video, sound): (Vec<_>, Vec<_>) = packets.into_iter().partition(|p| p.0);
    let spoil = |packets: &[(bool, u64, Box<[u8]>)]| {
        let mut data = whole.to_vec();
        for (_, _, p) in packets {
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

/// A card that makes gray pictures of anything, all at the end, where it may
/// fail once `gives` of them were taken.
struct Gray {
    held: VecDeque<u64>,
    ended: bool,
    gives: Option<usize>,
}

impl DecodeFilm for Gray {
    fn give(&mut self, _: &[u8], at: u64) -> Result<(), String> {
        self.held.push_back(at);
        Ok(())
    }

    fn next(&mut self) -> Result<Option<u64>, String> {
        if !self.ended && self.gives.is_none_or(|n| n == 0) {
            return Ok(None);
        }
        let next = self.held.pop_front();
        self.gives = self.gives.map(|n| n - usize::from(next.is_some()));
        Ok(next)
    }

    fn copy(&mut self, to: &mut I420) -> Result<(), String> {
        *to = I420 {
            width: 96,
            height: 64,
            y: vec![126; 96 * 64],
            u: vec![128; 48 * 32],
            v: vec![128; 48 * 32],
        };
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.ended = true;
        match self.gives {
            Some(_) => Err("lost".into()),
            None => Ok(()),
        }
    }

    fn clear(&mut self) -> Result<(), String> {
        self.held.clear();
        self.ended = false;
        Ok(())
    }
}

fn gray(gives: Option<usize>) -> Cards {
    Box::new(move |_, _| {
        let open = move |_: &hardware::Sequence| {
            let (held, ended) = (VecDeque::new(), false);
            Ok(Box::new(Gray { held, ended, gives }) as Box<dyn DecodeFilm>)
        };
        Some(Arc::new(open) as hardware::OpenFilm)
    })
}

#[test]
fn a_card_that_fails_at_the_end_only_loses_what_it_held() {
    let end = |gives| {
        let mut r = Reader::open(sample("hevc.mp4"), &gray(gives)).unwrap();
        (pictures(&mut r).len(), r.failed)
    };
    let (all, failed) = end(None);
    assert!(all > 8 && failed.is_none(), "{all} {failed:?}");
    // six are given, of which some still waited for their turn
    let (some, failed) = end(Some(6));
    assert!((1..all).contains(&some) && failed.is_none(), "{some}");
    assert_eq!(end(Some(0)), (0, Some(Unplayable::Codec("HEVC".into()))));
}

/// The sample, with the packets that `spoils` says made of nothing: it gets
/// the number of each among those of its kind.
fn spoiled(name: &str, spoils: impl Fn(bool, usize) -> bool) -> Reader {
    let whole = sample(name);
    let mut r = open(whole.clone()).unwrap();
    let (mut data, mut counts) = (whole.to_vec(), [0; 2]);
    while let Some((video, _, p)) = r.packet() {
        let n = &mut counts[usize::from(video)];
        if spoils(video, *n) {
            let at = data.windows(p.len()).position(|w| w == &p[..]).unwrap();
            data[at..at + p.len()].fill(0xFF);
        }
        *n += 1;
    }
    open(Arc::new(data)).unwrap()
}

#[test]
fn errors_count_only_in_a_row() {
    let mut r = spoiled("h264.mp4", |video, n| video && n == 19);
    r.bad = 50;
    let mut seen = 0;
    while seen == 0 {
        let items = r.next().unwrap();
        seen = items
            .iter()
            .filter(|i| !matches!(i, Item::Sound(_)))
            .count();
    }
    assert_eq!(r.bad, 0, "a good one");
    assert!(pictures(&mut r).len() > 10);
    assert_eq!((r.bad, &r.failed), (1, &None), "it was seen");
    // the sound of a video counts for nothing
    let mut r = spoiled("h264.mp4", |video, _| !video);
    r.bad = 50;
    r.next();
    r.next();
    assert_eq!(r.bad, 0);
    r.bad = 7;
    r.next();
    assert_eq!(r.bad, 7);
}

#[test]
fn nothing_to_see_there_is_no_failure() {
    let mut r = open(sample("h264.mp4")).unwrap();
    r.seek(60_000);
    assert_eq!((pictures(&mut r), r.failed), (vec![], None));
}

#[test]
fn a_format_that_is_damaged_goes_on_after_that() {
    let mut data = sample("av1.webm").to_vec();
    // the head of a group of packets
    data[840..844].iter_mut().for_each(|b| *b ^= 0x55);
    let mut r = open(Arc::new(data)).unwrap();
    assert_eq!(pictures(&mut r).len(), 20);
}

#[test]
fn a_sound_that_is_not_known_stops_no_video() {
    let other = |name| {
        let mut data = sample(name).to_vec();
        let at = data.windows(4).position(|w| w == b"esds").unwrap();
        // AAC, to AC-3
        assert_eq!(data[at + 21], 0x40);
        data[at + 21] = 0xA5;
        open(Arc::new(data))
    };
    assert!(matches!(
        other("sound.m4a").err(),
        Some(Unplayable::Codec(_))
    ));
    let mut r = other("h264.mp4").unwrap();
    assert!(!r.info.sound);
    let expected = pictures(&mut open(sample("h264.mp4")).unwrap());
    assert_eq!(pictures(&mut r), expected);
}

#[test]
fn a_search_reads_from_the_right_packet() {
    // (video, its time), the first one read
    let first = |name, ms| {
        let mut r = open(sample(name)).unwrap();
        r.seek(ms);
        loop {
            let (video, at, _) = r.packet().unwrap();
            if video || r.info.size.is_none() {
                return at;
            }
        }
    };
    let key = |name, n: usize| {
        let mut r = open(sample(name)).unwrap();
        let mut packets = std::iter::from_fn(|| r.packet()).filter(|p| p.0);
        packets.nth(n).unwrap().1
    };
    for name in ["h264.mp4", "av1.webm", "av1.mp4"] {
        let (start, next) = (key(name, 0), key(name, 10));
        assert!(start < 10 && (1000..1010).contains(&next), "{name}: {next}");
        for (ms, from) in [(next - 1, start), (next, next), (1850, next), (300, start)] {
            assert_eq!(first(name, ms), from, "{name} to {ms}");
        }
    }
    // a little before
    let at = first("sound.webm", 1000);
    assert!((870..=900).contains(&at), "{at}");
    for name in ["sound.wav", "sound.m4a"] {
        let at = first(name, 1000);
        assert!((800..=1000).contains(&at), "{name}: {at}");
    }
}

#[test]
fn what_is_ready_says_whether_to_read_more() {
    let film = Ahead {
        film: true,
        playing: true,
        searches: false,
        pictures: 0,
        sound: Some(0),
        due: false,
    };
    for (pictures, sound, wants) in [
        (0, None, true),
        (PICTURES - 1, None, true),
        (PICTURES, None, false),
        (PICTURES, Some(AHEAD_MS), false),
        (PICTURES, Some(AHEAD_MS - 1), true),
        (PICTURES - 1, Some(AHEAD_MS), true),
        // its pictures come much later
        (0, Some(4 * AHEAD_MS - 1), true),
        (0, Some(4 * AHEAD_MS), false),
        // or its sound does
        (MOST_PICTURES - 1, Some(0), true),
        (MOST_PICTURES, Some(0), false),
    ] {
        for searches in [false, true] {
            let ahead = Ahead {
                pictures,
                sound,
                searches,
                ..film
            };
            assert_eq!(ahead.wants(), wants, "{pictures} {sound:?}");
        }
        // stopped, a search is for one picture
        let stopped = Ahead {
            pictures,
            sound,
            searches: true,
            playing: false,
            ..film
        };
        assert_eq!(stopped.wants(), pictures == 0);
        let stopped = Ahead {
            searches: false,
            ..stopped
        };
        assert_eq!(stopped.wants(), wants);
    }
    let song = Ahead {
        film: false,
        ..film
    };
    for (sound, due, wants) in [
        (Some(AHEAD_MS - 1), false, true),
        (Some(AHEAD_MS), true, false),
        (None, true, true),
        (None, false, false),
    ] {
        assert_eq!(Ahead { sound, due, ..song }.wants(), wants, "{sound:?}");
    }
}

#[test]
fn a_decoder_gets_late_before_all_is() {
    assert_eq!(late(FEW - 1, 1000), (1000, 1000 + LEAD_MS));
    assert_eq!(late(FEW, 1000), (1000, 1000));
    assert_eq!(late(FEW + 1, 1000), (1000, 1000));
}

#[test]
fn a_card_is_for_large_videos_and_those_nothing_else_decodes() {
    for codec in [Codec::Av1, Codec::H264] {
        assert_eq!(patience(codec, (960, 540)), Some(TRIED));
        assert_eq!(patience(codec, (1920, 1080)), Some(TRIED));
        assert_eq!(patience(codec, (958, 540)), None);
    }
    assert_eq!(patience(Codec::Hevc, (96, 64)), Some(TRIED_ALONE));
}

/// On its own thread: who reads for ever must fail too.
fn in_time(test: impl FnOnce() + Send + 'static) {
    let (say, said) = channel();
    std::thread::spawn(move || {
        test();
        say.send(()).unwrap();
    });
    said.recv_timeout(Duration::from_secs(20)).unwrap();
}

/// A player whose turns the test takes, at a rate if there is a device, and
/// what it tells.
fn playing(name: &str, rate: Option<u32>) -> (Playing, Sender<Ask>, async_channel::Receiver<()>) {
    let (ask, asked) = channel();
    let (tell, told) = async_channel::bounded(1);
    let p = Playing::new(
        open(sample(name)).unwrap(),
        rate.map(Output::fake),
        sound::Queue::default(),
        asked,
        Arc::default(),
        tell,
    );
    (p, ask, told)
}

const TENTH: Duration = Duration::from_millis(100);

#[test]
fn a_video_starts_once_enough_is_ready() {
    in_time(|| {
        let (mut p, _ask, _) = playing("h264.mp4", Some(48_000));
        let state = |p: &Playing| (p.searches, p.at.playing, p.queue.lock().playing);
        p.show();
        assert_eq!(state(&p), (true, true, false), "nothing was read");
        p.fill();
        assert!(p.pictures.len() >= PICTURES);
        assert_eq!(p.shown, 0, "the first one shows, not those ready after it");
        p.show();
        assert_eq!(state(&p), (false, true, true));
        p.obey(Ask::Play(false));
        assert_eq!(state(&p), (false, false, false));
        p.obey(Ask::Volume(50));
        assert_eq!(p.queue.lock().gain, 0.5);
    });
}

#[test]
fn a_picture_shows_when_its_time_has_come() {
    in_time(|| {
        let (mut p, _ask, told) = playing("h264.mp4", None);
        p.fill();
        p.show();
        let ready = p.pictures.len();
        p.advance(Duration::from_millis(99));
        p.show();
        assert_eq!((p.shown, p.pictures.len()), (0, ready));
        p.advance(Duration::from_millis(1));
        p.show();
        assert_eq!((p.shown, p.pictures.len()), (100, ready - 1));
        // one read while it plays waits for its time, even if it is the only one
        p.pictures.clear();
        for _ in 0..100 {
            if p.pictures.is_empty() {
                p.read();
            }
        }
        p.show();
        assert_eq!((p.shown, p.pictures.len()), (100, 1));
        // told each quarter of a second, or when something shows
        p.pictures.clear();
        let _ = told.try_recv();
        p.advance(Duration::from_millis(149));
        p.show();
        assert!(told.try_recv().is_err(), "at {}", p.at.ms);
        p.advance(Duration::from_millis(1));
        p.show();
        assert!(told.try_recv().is_ok(), "at {}", p.at.ms);
    });
}

#[test]
fn what_is_asked_comes_before_what_is_read() {
    in_time(|| {
        let (mut p, ask, _) = playing("h264.mp4", None);
        ask.send(Ask::Seek(1200)).unwrap();
        p.fill();
        assert!(matches!(p.next, Some(Ask::Seek(1200))) && p.pictures.is_empty());
    });
}

#[test]
fn to_play_starts_over_only_at_the_end() {
    in_time(|| {
        let (mut p, _ask, _) = playing("h264.mp4", None);
        p.fill();
        p.show();
        p.advance(5 * TENTH);
        p.obey(Ask::Play(false));
        p.obey(Ask::Play(true));
        assert_eq!((p.at.ms, p.searches), (500, false));
        p.at.over = true;
        p.obey(Ask::Play(false));
        assert_eq!(p.at.ms, 500);
        p.obey(Ask::Play(true));
        assert_eq!((p.at.ms, p.searches, p.at.over), (0, true, false));
    });
}

#[test]
fn a_picture_is_made_again_only_if_stopped_and_too_small() {
    in_time(|| {
        let (mut p, _ask, _) = playing("h264.mp4", None);
        p.reader.within((32, 32));
        p.fill();
        p.show();
        p.obey(Ask::Within((64, 64)));
        assert!(!p.searches, "the next ones are larger");
        p.obey(Ask::Play(false));
        p.obey(Ask::Within((32, 32)));
        assert!(!p.searches, "it is large enough");
        p.obey(Ask::Within((96, 96)));
        assert!(p.searches);
    });
}

#[test]
fn time_follows_the_sound_then_the_clock() {
    let (mut p, _ask, _) = playing("sound.wav", Some(1000));
    let sound = |p: &Playing, played, waits| {
        let mut q = p.queue.lock();
        q.played = played;
        q.samples = vec![[0.; 2]; waits].into();
    };
    for (played, waits, read_all, at) in [
        (300, 5, false, 300),
        // late, not over
        (300, 0, false, 300),
        (350, 5, true, 350),
        // no more of it
        (400, 0, true, 450),
    ] {
        sound(&p, played, waits);
        p.read_all = read_all;
        p.advance(TENTH);
        assert_eq!(p.at.ms, at);
    }
    // and from there if it comes again
    p.read_all = false;
    sound(&p, 420, 5);
    p.advance(TENTH);
    assert_eq!(p.at.ms, 470);
}

#[test]
fn a_file_is_over_when_all_was_played() {
    let end = |rate, ms, says| {
        let (mut p, _ask, _) = playing("sound.wav", rate);
        p.reader.info.duration_ms = says;
        (p.read_all, p.at.ms) = (true, ms);
        p.show();
        (p.at.over, p.at.playing, p.at.ms)
    };
    // the clock goes to the end; a device has played it all
    assert_eq!(end(None, 1999, 2000), (false, true, 1999));
    assert_eq!(end(None, 2000, 2000), (true, false, 2000));
    assert_eq!(end(None, 2001, 2000), (true, false, 2000));
    assert_eq!(end(Some(1000), 1950, 2000), (true, false, 2000));
    // it did not say its length
    assert_eq!(end(Some(1000), 1950, 0), (true, false, 1950));
    // not before
    let (mut p, _ask, _) = playing("sound.wav", None);
    p.at.ms = 5000;
    p.show();
    assert_eq!((p.at.over, p.at.ms), (false, 2000));
}

#[test]
fn the_volume_gets_to_the_sound() {
    let (say, said) = channel();
    let output = move |queue: sound::Queue| {
        say.send(queue).unwrap();
        Ok(Output::fake(48_000))
    };
    let p = Player::start(sample("sound.wav"), none(), output).unwrap();
    let queue = said.recv().unwrap();
    p.set_volume(20);
    let since = Instant::now();
    while queue.lock().gain != 0.2 {
        assert!(since.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_picture_is_not_spare_when_its_time_is_searched() {
    let mut r = open(sample("h264.mp4")).unwrap();
    for n in 0..20 {
        r.seek(n * 100);
        assert_eq!(pictures(&mut r)[0].0, n * 100);
    }
}

#[test]
fn the_time_of_a_packet_is_not_its_turn() {
    let mut r = open(sample("h264.mp4")).unwrap();
    let packets = std::iter::from_fn(|| r.packet()).filter(|p| p.0);
    let mut times: Vec<_> = packets.map(|p| p.1).collect();
    assert_eq!(times[..2], [0, 400], "the ones between come after");
    times.sort_unstable();
    assert!(times.into_iter().eq((0..20).map(|n| n * 100)));
}

#[test]
fn what_a_card_makes_waits_for_what_shows_before() {
    let mut r = Reader::open(sample("hevc.mp4"), &gray(Some(usize::MAX))).unwrap();
    let mut read = || r.next().unwrap().len();
    let shown: Vec<_> = (0..6).map(|_| read()).collect();
    assert_eq!(shown, [0, 0, 0, 0, 1, 1]);
}

#[test]
fn any_number_of_channels_makes_two() {
    for (from, to) in [
        (&[][..], [0., 0.]),
        (&[0.5], [0.5, 0.5]),
        (&[0.5, -0.5], [0.5, -0.5]),
        (&[0.5, -0.5, 0.25], [0.405, -0.195]),
        (&[0.5, -0.5, 0.25, 1., 1., 1.], [0.405, -0.195]),
        (&[1., -1., 1.], [1., -0.18]),
        (&[1., -1., -1.], [0.18, -1.]),
    ] {
        let made = reader::two(from);
        let near = (0..2).all(|i| (made[i] - to[i]).abs() < 1e-6);
        assert!(near, "{from:?}: {made:?}");
    }
}

#[test]
fn a_picture_never_shows_after_a_later_one() {
    let mut last = None;
    let shown = [5, 5, 4, 6, 0, 7].map(|at| reader::is_next(&mut last, at));
    assert_eq!(shown, [true, false, false, true, false, true]);
}

#[test]
fn small_videos_have_the_colors_of_television() {
    assert_eq!(
        [480, 719, 720, 1080].map(|h| reader::colors(h).bt601),
        [true, true, false, false]
    );
}
