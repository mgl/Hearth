//! Reads a video or a sound, one packet after another.

use super::boxes::Times;
use super::coded::Coded;
use super::draw::{Drawing, Drawn};
use super::{Info, Unplayable};
use hearth_video::Codec;
use hearth_video::hardware::{Film, OpenFilm};
use hearth_video::picture::{Colors, I420, Planes};
use hearth_voice::codec::Decoder as Opus;
use openh264::OpenH264API;
use openh264::decoder::{DecodedYUV, Decoder as H264, DecoderConfig, Flush};
use openh264::formats::YUVSource;
use std::cmp::Reverse;
use std::collections::vec_deque::Drain;
use std::collections::{BinaryHeap, VecDeque};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::video::well_known::{CODEC_ID_AV1, CODEC_ID_HEVC};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Time, TimeBase, Timestamp};

/// Sides of a video, at most: more takes too long.
const MAX_SIDE: u32 = 4096;
/// How a file of Matroska or WebM starts.
const MATROSKA: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
/// What is read of a sound before the moment searched.
const BEFORE_MS: u64 = 100;
/// Packets in a row that cannot be read, of the video if there is one: it is
/// broken, not scratched.
const MAX_BAD: u32 = 100;
const OPUS_RATE: u32 = 48_000;
/// Of one Opus packet: 120 ms.
const OPUS_MAX: usize = 5760;

/// Pictures of a card that wait for those that show before them: so many come
/// first, at most, in what cameras and encoders make.
const HELD: usize = 4;

/// The graphics card's decoder for a video of this size, if one may be used.
pub(super) type Cards = Box<dyn Fn(Codec, (u32, u32)) -> Option<OpenFilm> + Send>;

pub(super) enum Item {
    Sound(Samples),
    Picture(Drawn),
    /// To show something meanwhile: the first one, before the card is ready,
    /// or one on the way to the moment searched.
    Early(Drawn),
}

/// A search that is not over by then shows where it is, unless it is as near
/// as that, and again after a while.
const SLOW: Duration = Duration::from_millis(300);
const FAR_MS: u64 = 500;
const AGAIN: Duration = Duration::from_millis(150);
/// A decoder that is late skips pictures, but shows one this often.
const LATE: Duration = Duration::from_millis(100);

/// Which pictures are of use.
#[derive(Clone, Copy)]
struct Wanted {
    /// Those from there, the moment searched.
    from: u64,
    /// Those before the first are late; before the second, the decoder leaves
    /// out what no other needs.
    late: (u64, u64),
}

/// Two channels, one after the other.
#[derive(Debug, Default)]
pub(super) struct Samples {
    pub at_ms: u64,
    pub rate: u32,
    pub data: Vec<[f32; 2]>,
}

pub(super) struct Reader {
    data: Arc<Vec<u8>>,
    /// Its format gave all, or an error.
    ended: bool,
    format: Box<dyn FormatReader>,
    sound: Option<Sound>,
    video: Option<Video>,
    pub info: Info,
    pub bad: u32,
    /// It made a picture.
    seen: bool,
    /// Before that, all is decoded and left out: the last search.
    from_ms: u64,
    /// The same for the sound, which may have been read further.
    sound_from_ms: u64,
    /// Until when the sound was read.
    sound_to_ms: u64,
    /// See [`Wanted`].
    pub late: (u64, u64),
    /// Of a search, before it shows where it is.
    pub slow: Duration,
    /// Read, but not decoded yet.
    kept: Option<Packet>,
    /// Why it reads no further, before its end.
    pub failed: Option<Unplayable>,
}

struct Sound {
    track: u32,
    base: Option<TimeBase>,
    decoder: SoundDecoder,
}

enum SoundDecoder {
    Rust(Box<dyn AudioDecoder>),
    Opus(Opus),
}

struct Video {
    track: u32,
    base: Option<TimeBase>,
    coded: Coded,
    times: Times,
    decoder: VideoDecoder,
    drawing: Drawing,
    /// Nothing was decoded yet.
    new: bool,
    /// From when on a search shows where it is.
    shows: Instant,
    /// When a picture was last made ready.
    drawn: Option<Instant>,
}

enum VideoDecoder {
    Card(Box<Card>),
    Ours(Ours),
}

struct Card {
    film: Film,
    /// In the order in which they show.
    held: VecDeque<Drawn>,
    /// When the last one that was given shows.
    last: Option<u64>,
}

pub(super) struct Ours {
    kind: OurDecoder,
    /// When the pictures being decoded show: they go in in another order.
    pub times: BinaryHeap<Reverse<u64>>,
}

enum OurDecoder {
    Av1(Box<hearth_video::codec::Decoder>),
    H264(Box<H264>),
}

/// Why a packet makes no picture.
enum Fault {
    /// It is wrong, maybe alone.
    Packet(String),
    /// The card does not decode this video.
    Card(String),
}

fn millis(base: Option<TimeBase>, ts: Timestamp) -> u64 {
    let time = base.and_then(|b| b.calc_time(ts));
    time.map_or(0, |t| (t.as_secs_f64().max(0.) * 1000.) as u64)
}

fn probe(data: &Arc<Vec<u8>>) -> Result<Box<dyn FormatReader>, Error> {
    struct Bytes(Arc<Vec<u8>>);
    impl AsRef<[u8]> for Bytes {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let source = Box::new(Cursor::new(Bytes(data.clone())));
    let stream = MediaSourceStream::new(source, Default::default());
    symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        Default::default(),
        Default::default(),
    )
}

impl Reader {
    pub fn open(data: Arc<Vec<u8>>, cards: &Cards) -> Result<Self, Unplayable> {
        let turned = super::boxes::rotation(&data);
        let mut read = data.clone();
        // its settings, which we read, are refused when they are long
        if let Some(video) = super::boxes::hevc(&data)
            && let Some(kind) = super::boxes::kind_of(video.config, &data)
        {
            Arc::make_mut(&mut read)[kind..kind + 4].copy_from_slice(b"free");
        }
        let format = probe(&read).map_err(|e| Unplayable::Broken(e.to_string()))?;
        let video = format.first_track(TrackType::Video);
        let video = video
            .map(|t| Video::new(t, &data, turned, cards))
            .transpose()?;
        let sound = format.default_track(TrackType::Audio).map(Sound::new);
        // a video without its sound is better than none
        let sound = match sound.transpose() {
            Err(e) if video.is_none() => return Err(e),
            other => other.ok().flatten(),
        };
        if video.is_none() && sound.is_none() {
            return Err(Unplayable::Broken("nothing to play".into()));
        }
        let length = |t: &Track| {
            let of = |d: u64| millis(t.time_base, Timestamp::new(i64::try_from(d).unwrap_or(0)));
            t.duration.map(|d| d.get()).or(t.num_frames).map_or(0, of)
        };
        let all = format.media_info();
        let all_ms = all.duration.map_or(0, |d| {
            millis(
                all.time_base,
                Timestamp::new(i64::try_from(d.get()).unwrap_or(0)),
            )
        });
        let longest = format.tracks().iter().map(length).max();
        let info = Info {
            duration_ms: longest.unwrap_or(0).max(all_ms),
            size: video.as_ref().map(|v| v.drawing.size()),
            sound: sound.is_some(),
        };
        Ok(Self {
            data: read,
            ended: false,
            format,
            sound,
            video,
            info,
            bad: 0,
            seen: false,
            from_ms: 0,
            sound_from_ms: 0,
            sound_to_ms: 0,
            late: (0, 0),
            slow: SLOW,
            kept: None,
            failed: None,
        })
    }

    /// What the next packet holds, maybe nothing. `None` at the end.
    pub fn next(&mut self) -> Option<Vec<Item>> {
        let packet = match self
            .kept
            .take()
            .map_or_else(|| self.format.next_packet(), |p| Ok(Some(p)))
        {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.ended = true;
                return self.rest();
            }
            Err(Error::DecodeError(_)) if self.fails() => return Some(Vec::new()),
            Err(e) => {
                // often a file that was cut: what there was has played
                tracing::debug!("player: {e}");
                self.ended = true;
                return self.rest();
            }
        };
        if let Some(v) = &mut self.video
            && v.track == packet.track_id
            && std::mem::take(&mut v.new)
            && let Some(first) = v.first(&packet)
        {
            self.kept = Some(packet);
            return Some(vec![Item::Early(first)]);
        }
        let mut items = Vec::new();
        let wanted = self.wanted();
        // a video goes on without its sound, not without its pictures
        let matters = (self.video.as_ref()).is_none_or(|v| v.track == packet.track_id);
        let of = |track| track == packet.track_id;
        let sound = self.sound.as_mut().filter(|s| of(s.track));
        let video = self.video.as_mut().filter(|v| of(v.track));
        let read = if let Some(v) = video {
            v.read(&packet, wanted, &mut |p| items.push(p))
        } else if let Some(s) = sound {
            let read = s.read(&packet).map(|s| items.push(Item::Sound(s)));
            read.map_err(Fault::Packet)
        } else {
            Ok(())
        };
        match read {
            Ok(()) => self.bad = if matters { 0 } else { self.bad },
            Err(Fault::Packet(e)) => {
                tracing::debug!("player: {e}");
                if matters && !self.fails() {
                    return None;
                }
            }
            Err(Fault::Card(e)) => {
                if !self.leave_card(&e) {
                    return None;
                }
            }
        }
        let from = self.sound_from_ms;
        items.retain_mut(|i| match i {
            Item::Sound(s) => s.starts_at(from),
            Item::Picture(_) | Item::Early(_) => true,
        });
        for i in &items {
            match i {
                Item::Sound(s) => self.sound_to_ms = s.end_ms(),
                Item::Picture(_) | Item::Early(_) => self.seen = true,
            }
        }
        Some(items)
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            from: self.from_ms,
            late: self.late,
        }
    }

    /// The pictures are for this room; whether they get larger.
    pub fn within(&mut self, room: (u32, u32)) -> bool {
        let video = self.video.as_mut();
        video.is_some_and(|v| v.drawing.within(room))
    }

    /// The processor decodes the rest of this video, from the picture that the
    /// card owed; `false` if it cannot.
    fn leave_card(&mut self, why: &str) -> bool {
        tracing::warn!("player: this video is no more decoded by the card: {why}");
        let Some(v) = &mut self.video else {
            return false;
        };
        let VideoDecoder::Card(card) = &v.decoder else {
            return false;
        };
        let from = card.last.map_or(self.from_ms, |at| at + 1);
        match Ours::new(v.coded.codec) {
            Ok(ours) => v.decoder = VideoDecoder::Ours(ours),
            Err(e) => {
                tracing::warn!("player: nothing else decodes it: {e:?}");
                self.failed = Some(e);
                return false;
            }
        }
        let sound = self.sound_to_ms.max(self.sound_from_ms);
        self.seek(from);
        self.sound_from_ms = sound;
        true
    }

    #[cfg(test)]
    pub fn on_card(&self) -> bool {
        let video = self.video.as_ref();
        video.is_some_and(|v| matches!(v.decoder, VideoDecoder::Card(_)))
    }

    /// The next packet as it is, its time, and whether it is of the video.
    #[cfg(test)]
    pub fn packet(&mut self) -> Option<(bool, u64, Box<[u8]>)> {
        let p = self.format.next_packet().ok()??;
        let video = self.video.as_ref().filter(|v| v.track == p.track_id);
        let base = self.sound.as_ref().and_then(|s| s.base);
        let at = video.map_or_else(|| millis(base, p.pts), |v| v.shown(&p));
        Some((video.is_some(), at, p.data))
    }

    /// Whether to go on after one more error.
    fn fails(&mut self) -> bool {
        self.bad += 1;
        if self.bad >= MAX_BAD {
            self.failed = Some(Unplayable::Broken("too many errors".into()));
        }
        self.failed.is_none()
    }

    /// The pictures that the decoder still holds, once.
    fn rest(&mut self) -> Option<Vec<Item>> {
        let mut items = Vec::new();
        if let Some(v) = &mut self.video {
            let end = v.finish(self.from_ms, &mut |p| items.push(p));
            self.seen |= !items.is_empty();
            if let Err(e) = end {
                if self.leave_card(&e) {
                    return Some(items);
                }
                // only its last pictures are missing
                if self.seen {
                    self.failed = None;
                }
            } else if !self.seen && self.bad > 0 {
                self.failed = Some(Unplayable::Broken("no picture".into()));
            }
        }
        (!items.is_empty()).then_some(items)
    }

    /// Go on from there.
    pub fn seek(&mut self, ms: u64) {
        self.kept = None;
        self.go_to(ms);
        (self.from_ms, self.sound_from_ms, self.bad) = (ms, ms, 0);
        (self.sound_to_ms, self.late) = (0, (0, 0));
        if let Some(s) = &mut self.sound {
            match &mut s.decoder {
                SoundDecoder::Rust(d) => d.reset(),
                SoundDecoder::Opus(d) => d.reset(),
            }
        }
        if let Some(v) = &mut self.video {
            v.restart(self.slow);
        }
    }
}

impl Reader {
    /// Have the next packets be those of `ms`, from the picture before it that
    /// is whole: a format may stop at one made from others.
    fn go_to(&mut self, ms: u64) {
        if self.data.starts_with(&MATROSKA) {
            self.walk_to(ms);
            return;
        }
        let Some(track) = self.video.as_ref().map(|v| v.track) else {
            self.jump(at(ms, None));
            return;
        };
        let whole = [0, 1000, 4000, 16_000, u64::MAX]
            .into_iter()
            .find_map(|back| {
                let from = at(ms.saturating_sub(back), Some(track));
                self.jump(from).then(|| self.last_whole(ms)).flatten()
            });
        let whole = whole.map(|ts| SeekTo::Timestamp {
            ts,
            track_id: track,
        });
        self.jump(whole.unwrap_or(at(0, Some(track))));
    }

    /// The same from the start, one packet after another. All is in memory and
    /// nothing is decoded, so it is quick; the reader of Matroska mistakes the
    /// times of what follows a jump.
    fn walk_to(&mut self, ms: u64) {
        let mut before = 0;
        self.start_over();
        for n in 0.. {
            let Ok(Some(p)) = self.format.next_packet() else {
                break;
            };
            let (at, starts) = match &self.video {
                Some(v) => match v.track == p.track_id {
                    true => (v.shown(&p), v.coded.is_whole(&p.data)),
                    false => (0, false),
                },
                // a decoder of sounds is right only after a few packets
                None => {
                    let base = self.sound.as_ref().and_then(|s| s.base);
                    (millis(base, p.pts) + BEFORE_MS, true)
                }
            };
            if at > ms {
                break;
            }
            if starts {
                before = n;
            }
        }
        self.start_over();
        for _ in 0..before {
            let _ = self.format.next_packet();
        }
    }

    fn start_over(&mut self) {
        match probe(&self.data) {
            Ok(new) => (self.format, self.ended) = (new, false),
            Err(e) => tracing::debug!("player: no search: {e}"),
        }
    }

    /// The last picture from here to `ms` that is made from no other.
    fn last_whole(&mut self, ms: u64) -> Option<Timestamp> {
        let v = self.video.as_ref()?;
        let mut whole = None;
        loop {
            let Ok(Some(p)) = self.format.next_packet() else {
                self.ended = true;
                return whole;
            };
            if p.track_id != v.track {
                continue;
            }
            if millis(v.base, p.pts) > ms {
                return whole;
            }
            if v.coded.is_whole(&p.data) && v.shown(&p) <= ms {
                whole = Some(p.dts);
            }
        }
    }

    fn jump(&mut self, to: SeekTo) -> bool {
        // an MP4 read to its end gives nothing more, whatever is asked
        if self.ended {
            self.start_over();
        }
        let done = self.format.seek(SeekMode::Accurate, to);
        if let Err(e) = &done {
            tracing::debug!("player: no search: {e}");
        }
        done.is_ok()
    }
}

fn at(ms: u64, track_id: Option<u32>) -> SeekTo {
    SeekTo::Time {
        time: Time::try_from_secs_f64(ms as f64 / 1000.).unwrap_or_default(),
        track_id,
    }
}

impl Samples {
    fn end_ms(&self) -> u64 {
        self.at_ms + self.data.len() as u64 * 1000 / u64::from(self.rate.max(1))
    }

    /// Leave out what is before `ms`; whether something is left.
    fn starts_at(&mut self, ms: u64) -> bool {
        let early = ms.saturating_sub(self.at_ms) * u64::from(self.rate) / 1000;
        let early = usize::try_from(early).map_or(self.data.len(), |n| n.min(self.data.len()));
        if early > 0 {
            self.data.drain(..early);
            self.at_ms = ms;
        }
        !self.data.is_empty()
    }
}

impl Sound {
    fn new(t: &Track) -> Result<Self, Unplayable> {
        let params = t.codec_params.as_ref().and_then(|p| p.audio());
        let params = params.ok_or_else(|| Unplayable::Codec("?".into()))?;
        let unknown = |e: String| Unplayable::Codec(e);
        let decoder = match params.codec {
            CODEC_ID_OPUS => {
                let opus = Opus::new_mono(OPUS_RATE as i32);
                SoundDecoder::Opus(opus.map_err(|e| unknown(e.to_string()))?)
            }
            _ => SoundDecoder::Rust(
                symphonia::default::get_codecs()
                    .make_audio_decoder(params, &Default::default())
                    .map_err(|e| unknown(e.to_string()))?,
            ),
        };
        Ok(Self {
            track: t.id,
            base: t.time_base,
            decoder,
        })
    }

    fn read(&mut self, packet: &Packet) -> Result<Samples, String> {
        let at_ms = millis(self.base, packet.pts);
        match &mut self.decoder {
            SoundDecoder::Opus(d) => {
                let mut pcm = vec![0.; OPUS_MAX];
                let n = d.decode_float(Some(&packet.data), &mut pcm, false);
                let n = n.map_err(|e| e.to_string())?;
                Ok(Samples {
                    at_ms,
                    rate: OPUS_RATE,
                    data: pcm[..n].iter().map(|&s| [s, s]).collect(),
                })
            }
            SoundDecoder::Rust(d) => {
                let decoded = d.decode(packet).map_err(|e| e.to_string())?;
                let channels = decoded.spec().channels().count().max(1);
                let rate = decoded.spec().rate();
                let mut all = vec![0f32; decoded.samples_interleaved()];
                decoded.copy_to_slice_interleaved(&mut all);
                Ok(Samples {
                    at_ms,
                    rate,
                    data: all.chunks_exact(channels).map(two).collect(),
                })
            }
        }
    }
}

/// Two channels from any number: with more, the front ones and a part of the
/// center, where voices are.
pub(super) fn two(frame: &[f32]) -> [f32; 2] {
    match *frame {
        [] => [0.; 2],
        [one] => [one, one],
        [l, r] => [l, r],
        [l, r, c, ..] => [l, r].map(|s| ((s + c * 0.7) * 0.6).clamp(-1., 1.)),
    }
}

impl Video {
    fn new(t: &Track, file: &[u8], turned: u16, cards: &Cards) -> Result<Self, Unplayable> {
        let params = t.codec_params.as_ref().and_then(|p| p.video());
        let (av1, hevc) = (super::boxes::av1(file), super::boxes::hevc(file));
        let known = av1.map(|e| (CODEC_ID_AV1, e));
        let known = known.or(hevc.map(|e| (CODEC_ID_HEVC, e)));
        let (size, coded) = match (known, params) {
            (Some((codec, e)), _) => (e.size, Coded::new(codec, e.config)),
            (None, Some(p)) => {
                let size = p.width.zip(p.height);
                let (w, h) = size.ok_or_else(|| Unplayable::Broken("no size".into()))?;
                let config = p.extra_data.first().map_or(&[][..], |e| &e.data);
                ((w.into(), h.into()), Coded::new(p.codec, config))
            }
            (None, None) => return Err(Unplayable::Codec("?".into())),
        };
        let (coded, (w, h)) = (coded?, size);
        if w < 2 || h < 2 || w.max(h) > MAX_SIDE {
            return Err(Unplayable::Large(w, h));
        }
        let times = super::boxes::times(file);
        // a card is told when each picture shows, not in which order
        let card = match times == Times::Unknown && coded.codec != Codec::Av1 {
            true => None,
            false => cards(coded.codec, size).filter(|_| coded.is_plain()),
        };
        let decoder = match card {
            Some(open) => VideoDecoder::Card(Box::new(Card {
                film: Film::new(coded.codec, open),
                held: VecDeque::new(),
                last: None,
            })),
            None => VideoDecoder::Ours(Ours::new(coded.codec)?),
        };
        Ok(Self {
            track: t.id,
            base: t.time_base,
            coded,
            times,
            decoder,
            drawing: Drawing::new(size, turned),
            new: true,
            shows: Instant::now(),
            drawn: None,
        })
    }

    /// When the picture of a packet shows.
    fn shown(&self, packet: &Packet) -> u64 {
        let listed = match &self.times {
            Times::Listed(all) => {
                let found = all.binary_search_by_key(&packet.dts.get(), |t| t.0);
                found.ok().map(|n| Timestamp::new(all[n].1))
            }
            _ => None,
        };
        millis(self.base, listed.unwrap_or(packet.pts))
    }

    /// The first picture, by the processor: a card takes a few tenths of a
    /// second to be ready.
    fn first(&mut self, packet: &Packet) -> Option<Drawn> {
        if !matches!(self.decoder, VideoDecoder::Card(_)) {
            return None;
        }
        let mut ours = Ours::new(self.coded.codec).ok()?;
        let at = self.shown(packet);
        let mut first = None;
        let drawing = &mut self.drawing;
        let mut show = |p: Planes, _| first = Some(drawing.keep(p, at));
        if let Ok(frame) = self.coded.frame(&packet.data) {
            let _ = ours.decode(&frame, &mut show);
            ours.finish(&mut show);
        }
        // the card gets the settings again
        self.coded.restart();
        first
    }

    fn read(
        &mut self,
        packet: &Packet,
        wanted: Wanted,
        show: &mut dyn FnMut(Item),
    ) -> Result<(), Fault> {
        let Wanted { from, late } = wanted;
        let at = self.shown(packet);
        if at < from.max(late.1) && self.coded.is_spare(&packet.data) {
            return Ok(());
        }
        let frame = self.coded.frame(&packet.data).map_err(Fault::Packet)?;
        let (drawing, shows) = (&mut self.drawing, &mut self.shows);
        let mut early = |at| {
            let shown = at + FAR_MS < from && Instant::now() >= *shows;
            if shown {
                *shows = Instant::now() + AGAIN;
            }
            shown
        };
        match &mut self.decoder {
            VideoDecoder::Card(card) => {
                let Card { film, held, last } = &mut **card;
                let hold = &mut |p: &mut I420, colors, at| {
                    let p = drawing.take(p, colors, at);
                    match at >= from {
                        true => hold(held, p),
                        false => show(Item::Early(p)),
                    }
                };
                let wanted = &mut |at| at >= from || early(at);
                film.decode(&frame, at, wanted, hold).map_err(Fault::Card)?;
                let ready = held.len().saturating_sub(HELD);
                give(held.drain(..ready), last, show);
                Ok(())
            }
            VideoDecoder::Ours(ours) => {
                ours.times.push(Reverse(at));
                let drawn = &mut self.drawn;
                let done = ours.decode(&frame, &mut |p, at| {
                    if early(at) {
                        show(Item::Early(drawing.keep(p, at)));
                    } else if at >= from
                        && (at >= late.0 || drawn.is_none_or(|d| d.elapsed() >= LATE))
                    {
                        *drawn = Some(Instant::now());
                        show(Item::Picture(drawing.keep(p, at)));
                    }
                });
                done.map_err(Fault::Packet)
            }
        }
    }

    /// An error is the card's.
    fn finish(&mut self, from: u64, show: &mut dyn FnMut(Item)) -> Result<(), String> {
        let drawing = &mut self.drawing;
        match &mut self.decoder {
            VideoDecoder::Card(card) => {
                let Card { film, held, last } = &mut **card;
                film.finish(&mut |at| at >= from, &mut |p, colors, at| {
                    hold(held, drawing.take(p, colors, at));
                })?;
                give(held.drain(..), last, show);
            }
            VideoDecoder::Ours(ours) => ours.finish(&mut |p, at| {
                if at >= from {
                    show(Item::Picture(drawing.keep(p, at)));
                }
            }),
        }
        Ok(())
    }

    fn restart(&mut self, slow: Duration) {
        self.coded.restart();
        self.shows = Instant::now() + slow;
        match &mut self.decoder {
            VideoDecoder::Card(card) => {
                card.film.clear();
                card.held.clear();
                card.last = None;
            }
            // what it holds is of before
            VideoDecoder::Ours(ours) => {
                if let Ok(new) = Ours::new(self.coded.codec) {
                    *ours = new;
                }
            }
        }
    }
}

/// Put a picture of the card among those that wait.
fn hold(held: &mut VecDeque<Drawn>, p: Drawn) {
    let n = held.partition_point(|h| h.at_ms <= p.at_ms);
    held.insert(n, p);
}

/// Show those whose time has not passed.
fn give(ready: Drain<Drawn>, last: &mut Option<u64>, show: &mut dyn FnMut(Item)) {
    ready
        .filter(|p| is_next(last, p.at_ms))
        .for_each(|p| show(Item::Picture(p)));
}

/// Whether this time comes after the last one, which it then becomes.
pub(super) fn is_next(last: &mut Option<u64>, at: u64) -> bool {
    let next = last.is_none_or(|last| last < at);
    if next {
        *last = Some(at);
    }
    next
}

impl Ours {
    pub fn new(codec: Codec) -> Result<Self, Unplayable> {
        let kind = match codec {
            Codec::Av1 => {
                let decoder = hearth_video::codec::Decoder::new().map_err(Unplayable::Broken)?;
                OurDecoder::Av1(Box::new(decoder))
            }
            Codec::H264 => {
                let decoder = h264().map_err(|e| Unplayable::Broken(e.to_string()))?;
                OurDecoder::H264(Box::new(decoder))
            }
            Codec::Hevc => return Err(Unplayable::Codec("HEVC".into())),
        };
        Ok(Self {
            kind,
            times: BinaryHeap::new(),
        })
    }

    #[cfg(test)]
    pub fn codec(&self) -> Codec {
        match self.kind {
            OurDecoder::Av1(_) => Codec::Av1,
            OurDecoder::H264(_) => Codec::H264,
        }
    }

    pub fn decode(
        &mut self,
        frame: &[u8],
        show: &mut dyn FnMut(Planes, u64),
    ) -> Result<(), String> {
        let times = &mut self.times;
        let mut next = || times.pop().map_or(0, |Reverse(at)| at);
        match &mut self.kind {
            OurDecoder::Av1(d) => d.decode(frame, |p| show(p, next())),
            OurDecoder::H264(d) => {
                if let Some(p) = d.decode(frame).map_err(|e| e.to_string())? {
                    show(planes(&p), next());
                }
                Ok(())
            }
        }
    }

    pub fn finish(&mut self, show: &mut dyn FnMut(Planes, u64)) {
        let OurDecoder::H264(d) = &mut self.kind else {
            return;
        };
        for p in d.flush_remaining().unwrap_or_default() {
            show(planes(&p), self.times.pop().map_or(0, |Reverse(at)| at));
        }
    }
}

/// It gives the pictures in the order in which they show, so holds some back.
fn h264() -> Result<H264, openh264::Error> {
    let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    H264::with_api_config(OpenH264API::from_source(), config)
}

/// It does not say its colors: those that everyone takes for its size.
fn planes<'a>(p: &'a DecodedYUV<'_>) -> Planes<'a> {
    let ((w, h), (y_stride, uv_stride, _)) = (p.dimensions(), p.strides());
    Planes {
        width: w as u32,
        height: h as u32,
        y: p.y(),
        u: p.u(),
        v: p.v(),
        y_stride,
        uv_stride,
        colors: colors(h),
    }
}

/// Those that a video this high most likely has.
pub(super) fn colors(h: usize) -> Colors {
    Colors {
        bt601: h < 720,
        full: false,
    }
}
