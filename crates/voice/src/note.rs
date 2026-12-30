//! Voice messages: speech recorded, encoded with Opus and stored as an Ogg
//! Opus file (RFC 7845), so that a saved voice message plays in any player.
//! It is sent like any other file, through the relay's store-and-forward
//! queue: the fallback when a call cannot hold.

use crate::codec::{self, Decoder, Encoder};
use crate::{FRAME, RATE, ctl};

/// Media type of a voice message.
pub const MIME: &str = "audio/ogg";
/// Longest voice message.
pub const MAX_MS: u32 = 10 * 60 * 1000;
const MAX_SAMPLES: u64 = MAX_MS as u64 * RATE as u64 / 1000;
/// Clear wideband speech in 60 ms packets: about 120 KB a minute, silence
/// almost free (DTX). The transport is reliable: no FEC, no DRED.
const BITRATE: i32 = 16_000;
const PACKET: usize = 3 * FRAME;
/// Samples the decoder outputs before the first one recorded: the
/// encoder's lookahead at 48 kHz (checked by a test).
const PRE_SKIP: u16 = 312;
/// Largest Opus packet (RFC 6716, 3.4): 1275 bytes per frame, at most three
/// 20 ms frames in a 60 ms packet.
const MAX_PACKET_BYTES: usize = 3825;

#[derive(Debug, PartialEq, Eq)]
pub enum NoteError {
    /// Not a voice message: what is wrong with it.
    Format(&'static str),
    Codec(codec::Error),
}

impl std::fmt::Display for NoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(what) => write!(f, "not a voice message: {what}"),
            Self::Codec(e) => write!(f, "voice message: {e}"),
        }
    }
}

impl std::error::Error for NoteError {}

impl From<codec::Error> for NoteError {
    fn from(e: codec::Error) -> Self {
        Self::Codec(e)
    }
}

/// Records a voice message: 48 kHz mono in, an Ogg Opus file out.
pub struct NoteEncoder {
    enc: Encoder,
    /// Samples waiting for a whole packet.
    pending: Vec<f32>,
    packets: Vec<Vec<u8>>,
    /// Samples taken, at most `limit`.
    samples: u64,
    limit: u64,
}

impl NoteEncoder {
    pub fn new() -> codec::Result<Self> {
        Self::with(BITRATE, ctl::SIGNAL_VOICE)
    }

    /// For the sounds of the app: the codec of voice bends their notes.
    pub fn for_sounds() -> codec::Result<Self> {
        Self::with(64_000, ctl::SIGNAL_MUSIC)
    }

    fn with(bitrate: i32, signal: i32) -> codec::Result<Self> {
        let mut enc = Encoder::new_voip(RATE as i32)?;
        for (req, v) in [
            (ctl::BITRATE, bitrate),
            (ctl::VBR, 1),
            (ctl::DTX, 1),
            (ctl::COMPLEXITY, 10),
            (ctl::SIGNAL, signal),
        ] {
            enc.set(req, v)?;
        }
        Ok(Self {
            enc,
            pending: Vec::with_capacity(PACKET),
            packets: Vec::new(),
            samples: 0,
            limit: MAX_SAMPLES,
        })
    }

    /// Record more samples (any length); past [`MAX_MS`] they are dropped.
    pub fn push(&mut self, pcm: &[f32]) -> codec::Result<()> {
        let room = usize::try_from(self.limit - self.samples).unwrap_or(usize::MAX);
        let pcm = &pcm[..pcm.len().min(room)];
        self.samples += pcm.len() as u64;
        self.pending.extend_from_slice(pcm);
        self.encode_pending()
    }

    /// Encode the whole packets waiting.
    fn encode_pending(&mut self) -> codec::Result<()> {
        let (whole, _) = self.pending.as_chunks::<PACKET>();
        let mut out = [0u8; MAX_PACKET_BYTES];
        for packet in whole {
            let n = self.enc.encode_float(packet, &mut out)?;
            self.packets.push(out[..n].to_vec());
        }
        let done = whole.len() * PACKET;
        self.pending.drain(..done);
        Ok(())
    }

    /// Length recorded so far.
    pub fn duration_ms(&self) -> u32 {
        (self.samples * 1000 / u64::from(RATE)) as u32
    }

    /// Whether the message reached [`MAX_MS`].
    pub fn is_full(&self) -> bool {
        self.samples >= self.limit
    }

    /// The Ogg Opus file. The last packets are padded with silence so that
    /// the lookahead does not cut the end; the file says where it ends.
    pub fn finish(mut self) -> codec::Result<Vec<u8>> {
        let decoded = u64::from(PRE_SKIP) + self.samples;
        let more = (decoded as usize).div_ceil(PACKET) - self.packets.len();
        self.pending.resize(more * PACKET, 0.0);
        self.encode_pending()?;
        Ok(ogg::write(&self.packets, PACKET as u64, decoded))
    }
}

/// Decode a voice message to 48 kHz mono.
pub fn decode(file: &[u8]) -> Result<Vec<f32>, NoteError> {
    decode_within(file, MAX_SAMPLES)
}

/// [`decode`], refusing more than `limit` samples recorded. The longest
/// recording comes in one padding packet more.
fn decode_within(file: &[u8], limit: u64) -> Result<Vec<f32>, NoteError> {
    let note = ogg::read(file)?;
    // a few bytes of packets can claim hours of audio: count first
    let mut total = 0u64;
    for p in &note.packets {
        total += codec::packet_samples(p).ok_or(NoteError::Format("bad Opus packet"))? as u64;
    }
    if total > limit + PACKET as u64 {
        return Err(NoteError::Format("too long"));
    }
    let mut dec = Decoder::new_mono(RATE as i32)?;
    let mut pcm = Vec::with_capacity(total as usize);
    let mut buf = [0f32; 6 * FRAME];
    for p in &note.packets {
        let n = dec.decode_float(Some(p), &mut buf, false)?;
        pcm.extend_from_slice(&buf[..n]);
    }
    let end = (note.end as usize).min(pcm.len());
    pcm.truncate(end);
    pcm.drain(..usize::from(note.pre_skip).min(end));
    Ok(pcm)
}

/// Plays a decoded voice message into the output, 20 ms at a time, over
/// whatever else is playing (a call).
pub struct Player {
    pcm: Vec<f32>,
    pos: usize,
    gain: f32,
}

impl Player {
    /// 48 kHz mono, as [`decode`] gives it, and how much louder it plays.
    pub fn new(pcm: Vec<f32>, gain: f32) -> Self {
        Self { pcm, pos: 0, gain }
    }

    /// Add the next samples to `out`; past the end, nothing.
    pub fn mix_into(&mut self, out: &mut [f32]) {
        let next = &self.pcm[self.pos..];
        let n = next.len().min(out.len());
        for (o, s) in out.iter_mut().zip(&next[..n]) {
            *o = (*o + s * self.gain).clamp(-1.0, 1.0);
        }
        self.pos += n;
    }

    pub fn done(&self) -> bool {
        self.pos == self.pcm.len()
    }

    /// Where playback is.
    pub fn position_ms(&self) -> u32 {
        (self.pos as u64 * 1000 / u64::from(RATE)) as u32
    }

    pub fn duration_ms(&self) -> u32 {
        (self.pcm.len() as u64 * 1000 / u64::from(RATE)) as u32
    }
}

/// The Ogg container (RFC 3533) with Opus inside (RFC 7845): one logical
/// stream, an `OpusHead` page, an `OpusTags` page, then the audio.
mod ogg {
    use super::NoteError;

    const SERIAL: u32 = 0x4845_4152;
    const CONTINUED: u8 = 1;
    const FIRST: u8 = 2;
    const LAST: u8 = 4;
    /// Audio packets per page: about 3 s at 60 ms.
    const PER_PAGE: usize = 50;

    /// CRC-32 of Ogg pages: polynomial 0x04c11db7, not reflected, zero
    /// initial value and no final XOR.
    const CRC: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut r = (i as u32) << 24;
            let mut b = 0;
            while b < 8 {
                r = if r & 0x8000_0000 != 0 {
                    (r << 1) ^ 0x04c1_1db7
                } else {
                    r << 1
                };
                b += 1;
            }
            t[i] = r;
            i += 1;
        }
        t
    };

    pub fn crc(data: &[u8]) -> u32 {
        data.iter()
            .fold(0, |c, &b| (c << 8) ^ CRC[((c >> 24) as u8 ^ b) as usize])
    }

    /// A page holding whole packets.
    pub fn page(out: &mut Vec<u8>, flags: u8, granule: u64, seq: u32, packets: &[&[u8]]) {
        let lacing: Vec<u8> = packets
            .iter()
            .flat_map(|p| {
                let full = p.len() / 255;
                std::iter::repeat_n(255, full).chain([(p.len() % 255) as u8])
            })
            .collect();
        raw_page(out, flags, granule, seq, &lacing, &packets.concat());
    }

    pub fn raw_page(
        out: &mut Vec<u8>,
        flags: u8,
        granule: u64,
        seq: u32,
        lacing: &[u8],
        body: &[u8],
    ) {
        let start = out.len();
        out.extend_from_slice(b"OggS\0");
        out.push(flags);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&SERIAL.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // CRC, below
        out.push(lacing.len() as u8);
        out.extend_from_slice(lacing);
        out.extend_from_slice(body);
        let sum = crc(&out[start..]);
        out[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
    }

    /// Lacing values a packet takes on a page.
    fn segments(p: &[u8]) -> usize {
        p.len() / 255 + 1
    }

    /// `packets` of `per_packet` samples each (each fits a page: Opus
    /// packets are a few KB at most); `end` is the granule position of the
    /// last sample, pre-skip included.
    pub fn write(packets: &[Vec<u8>], per_packet: u64, end: u64) -> Vec<u8> {
        assert!(packets.iter().all(|p| segments(p) <= 255));
        let mut out = Vec::with_capacity(packets.iter().map(|p| p.len() + 2).sum::<usize>() + 256);
        let mut head = b"OpusHead".to_vec();
        head.push(1); // version
        head.push(1); // mono
        head.extend_from_slice(&super::PRE_SKIP.to_le_bytes());
        head.extend_from_slice(&crate::RATE.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        head.push(0); // mapping family: mono or stereo
        page(&mut out, FIRST, 0, 0, &[&head]);
        let mut tags = b"OpusTags".to_vec();
        let vendor = b"Hearth";
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes()); // no comments
        page(&mut out, 0, 0, 1, &[&tags]);
        // pages of up to PER_PAGE packets and 255 lacing values; at least
        // one page, and at least one packet on each
        let (mut rest, mut done, mut seq) = (packets, 0u64, 2u32);
        loop {
            let mut lacing = 0;
            let n = rest
                .iter()
                .take(PER_PAGE)
                .take_while(|p| {
                    lacing += segments(p);
                    lacing <= 255
                })
                .count()
                .max(1)
                .min(rest.len());
            let (here, tail) = rest.split_at(n);
            rest = tail;
            done += n as u64;
            let refs: Vec<&[u8]> = here.iter().map(Vec::as_slice).collect();
            if rest.is_empty() {
                page(&mut out, LAST, end, seq, &refs);
                return out;
            }
            page(&mut out, 0, done * per_packet, seq, &refs);
            seq += 1;
        }
    }

    pub struct Note {
        pub pre_skip: u16,
        /// Granule position of the last page: pre-skip plus the samples.
        pub end: u64,
        pub packets: Vec<Vec<u8>>,
    }

    pub fn read(mut data: &[u8]) -> Result<Note, NoteError> {
        let bad = NoteError::Format;
        let mut packets: Vec<Vec<u8>> = Vec::new();
        // whether the last packet still waits for the rest of its bytes
        let mut open = false;
        let (mut end, mut seq, mut last) = (0u64, 0u32, false);
        while !data.is_empty() {
            if last {
                return Err(bad("data after the last page"));
            }
            if !data.starts_with(b"OggS\0") {
                return Err(bad("no Ogg page"));
            }
            if data.len() < 27 {
                return Err(bad("truncated"));
            }
            let flags = data[5];
            let n = data[26] as usize;
            let lacing = data.get(27..27 + n).ok_or(bad("truncated"))?;
            let len = 27 + n + lacing.iter().map(|&l| l as usize).sum::<usize>();
            let page = data.get(..len).ok_or(bad("truncated"))?;
            let mut zeroed = page.to_vec();
            zeroed[22..26].fill(0);
            // a fuzzer does not find checksums
            if !cfg!(fuzzing)
                && crc(&zeroed) != u32::from_le_bytes(page[22..26].try_into().unwrap())
            {
                return Err(bad("corrupt page"));
            }
            if u32::from_le_bytes(page[18..22].try_into().unwrap()) != seq {
                return Err(bad("missing page"));
            }
            if (flags & FIRST != 0) != (seq == 0) || (flags & CONTINUED != 0) != open {
                return Err(bad("pages out of order"));
            }
            let mut body = &page[27 + n..];
            for &l in lacing {
                if !open {
                    packets.push(Vec::new());
                }
                let (bytes, rest) = body.split_at(l as usize);
                packets.last_mut().unwrap().extend_from_slice(bytes);
                body = rest;
                open = l == 255;
            }
            end = u64::from_le_bytes(page[6..14].try_into().unwrap());
            last = flags & LAST != 0;
            seq += 1;
            data = &data[len..];
        }
        if !last || open {
            return Err(bad("truncated"));
        }
        let mut packets = packets.into_iter();
        let head = packets.next().ok_or(bad("no header"))?;
        if head.len() < 19 || &head[..8] != b"OpusHead" || head[8] != 1 || head[9] != 1 {
            return Err(bad("not mono Opus"));
        }
        let pre_skip = u16::from_le_bytes([head[10], head[11]]);
        if !packets.next().is_some_and(|t| t.starts_with(b"OpusTags")) {
            return Err(bad("no tags"));
        }
        let packets: Vec<Vec<u8>> = packets.collect();
        if end < u64::from(pre_skip) {
            return Err(bad("ends before it starts"));
        }
        Ok(Note {
            pre_skip,
            end,
            packets,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like test signal: a voiced tone with syllables and pauses.
    fn voice(samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let syllable = ((t * 4.0 * std::f32::consts::TAU).sin()).max(0.0);
                let pause = if (t % 2.0) < 1.6 { 1.0 } else { 0.0 };
                let f0 = 140.0 + 20.0 * (t * 1.3).sin();
                0.3 * syllable * pause * (t * f0 * std::f32::consts::TAU).sin()
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn record(pcm: &[f32]) -> Vec<u8> {
        let mut enc = NoteEncoder::new().unwrap();
        // as a sound card delivers it: in uneven chunks
        for chunk in pcm.chunks(441) {
            enc.push(chunk).unwrap();
        }
        assert_eq!(enc.duration_ms() as usize, pcm.len() * 1000 / RATE as usize);
        enc.finish().unwrap()
    }

    #[test]
    fn a_voice_message_round_trips() {
        let pcm = voice(3 * RATE as usize + 123);
        let file = record(&pcm);
        let out = decode(&file).unwrap();
        assert_eq!(
            out.len(),
            pcm.len(),
            "the decoder gives back what was recorded"
        );
        let (a, b) = (rms(&pcm), rms(&out));
        assert!((b / a - 1.0).abs() < 0.3, "{a} vs {b}");
    }

    #[test]
    fn a_sound_of_the_app_keeps_its_notes() {
        // knocks on wood
        let knock = |t: f32| match t < 0.0 {
            true => 0.0,
            false => (-38.0 * t).exp() * (std::f32::consts::TAU * 560.0 * t).sin(),
        };
        let pcm: Vec<f32> = (0..RATE)
            .map(|i| i as f32 / RATE as f32)
            .map(|t| 0.3 * (knock(t) + knock(t - 0.125) + knock(t - 0.5)))
            .collect();
        let missed = |mut enc: NoteEncoder| {
            enc.push(&pcm).unwrap();
            let out = decode(&enc.finish().unwrap()).unwrap();
            let gap: Vec<f32> = pcm.iter().zip(&out).map(|(a, b)| a - b).collect();
            rms(&gap) / rms(&pcm)
        };
        let sound = missed(NoteEncoder::for_sounds().unwrap());
        let voice = missed(NoteEncoder::new().unwrap());
        assert!(sound < 0.25 && sound < voice / 2.0, "{sound}, {voice}");
    }

    #[test]
    fn the_sound_is_not_shifted() {
        // a wrong pre-skip would move the onset by hundreds of samples
        let mut pcm = vec![0f32; RATE as usize];
        for (i, v) in pcm.iter_mut().enumerate().skip(24_000) {
            *v = 0.5 * (i as f32 * 0.05).sin();
        }
        let mut enc = NoteEncoder::new().unwrap();
        enc.push(&pcm).unwrap();
        let out = decode(&enc.finish().unwrap()).unwrap();
        let onset = out.iter().position(|v| v.abs() > 0.1).unwrap();
        assert!(onset.abs_diff(24_000) < 20, "onset at {onset}");
    }

    #[test]
    fn ten_seconds_of_speech_are_small() {
        let file = record(&voice(10 * RATE as usize));
        assert!(file.len() < 25_000, "{} bytes for 10 s", file.len());
        assert!(file.len() > 5_000, "{} bytes for 10 s", file.len());
    }

    #[test]
    fn pre_skip_is_the_encoders_lookahead() {
        const GET_LOOKAHEAD: i32 = 4027;
        let mut enc = NoteEncoder::new().unwrap();
        assert_eq!(enc.enc.get(GET_LOOKAHEAD).unwrap(), i32::from(PRE_SKIP));
        assert_eq!(enc.enc.get(ctl::BITRATE + 1).unwrap(), BITRATE);
        assert_eq!(enc.enc.get(ctl::DTX + 1).unwrap(), 1);
    }

    #[test]
    fn the_file_is_standard_ogg_opus() {
        let file = record(&voice(RATE as usize / 2));
        // first page: begins the stream, holds OpusHead
        assert_eq!(&file[..4], b"OggS");
        assert_eq!(file[5], 2);
        assert_eq!(&file[28..36], b"OpusHead");
        assert_eq!(u16::from_le_bytes([file[38], file[39]]), PRE_SKIP);
        // last page: ends it, its granule position is where the sound ends
        let last = file.windows(4).rposition(|w| w == b"OggS").unwrap();
        assert_eq!(file[last + 5], 4);
        let granule = u64::from_le_bytes(file[last + 6..last + 14].try_into().unwrap());
        assert_eq!(granule, u64::from(PRE_SKIP) + u64::from(RATE) / 2);
    }

    #[test]
    fn long_messages_span_pages_and_long_packets_span_segments() {
        let big = vec![7u8; 600];
        let packets: Vec<Vec<u8>> = (0..120)
            .map(|i| {
                if i == 60 {
                    big.clone()
                } else {
                    vec![i as u8; 30]
                }
            })
            .collect();
        let file = ogg::write(&packets, 2880, 120 * 2880);
        assert_eq!(file.windows(4).filter(|w| *w == b"OggS").count(), 2 + 3);
        let note = ogg::read(&file).unwrap();
        assert_eq!(note.packets, packets);
        assert_eq!(note.end, 120 * 2880);
        // a packet cut across two pages (as other muxers write them) is put
        // back together
        let mut file = ogg::write(&[], 2880, 0);
        let last = file.windows(4).rposition(|w| w == b"OggS").unwrap();
        file.truncate(last);
        ogg::raw_page(&mut file, 0, 0, 2, &[255, 255], &[1; 510]);
        ogg::raw_page(
            &mut file,
            1 | 4,
            2880,
            3,
            &[20, 3],
            &[[1; 20], [2; 20]].concat()[..23],
        );
        let note = ogg::read(&file).unwrap();
        assert_eq!(note.packets, [vec![1; 530], vec![2; 3]]);
        // a packet still open at the end is not a whole file
        let mut open = ogg::write(&[], 2880, 0);
        open.truncate(last);
        ogg::raw_page(&mut open, 4, 0, 2, &[255], &[1; 255]);
        assert!(matches!(
            ogg::read(&open),
            Err(NoteError::Format("truncated"))
        ));
    }

    #[test]
    fn pages_carry_the_ogg_checksum() {
        // CRC-32 with polynomial 0x04c11db7, zero initial value, no final
        // XOR: the POSIX cksum CRC without its final inversion
        assert_eq!(ogg::crc(b"123456789"), !0x765e_7680);
    }

    #[test]
    fn pages_hold_up_to_255_segments_and_count_samples() {
        // 254 + 1 segments fill a page exactly
        let packets = [vec![1u8; 253 * 255], vec![2u8; 10], vec![3u8; 10]];
        let file = ogg::write(&packets, 2880, 3 * 2880);
        let pages: Vec<usize> = (0..file.len() - 4)
            .filter(|&i| &file[i..i + 4] == b"OggS")
            .collect();
        assert_eq!(pages.len(), 2 + 2);
        assert_eq!(file[pages[2] + 26], 255);
        // a page's granule position counts the samples of the packets
        // completed on it
        let granule = |p: usize| u64::from_le_bytes(file[p + 6..p + 14].try_into().unwrap());
        assert_eq!(granule(pages[2]), 2 * 2880);
        assert_eq!(granule(pages[3]), 3 * 2880);
    }

    #[test]
    fn the_last_packet_is_only_padded_when_needed() {
        // the lookahead plus the recording fill exactly one packet
        let mut enc = NoteEncoder::new().unwrap();
        enc.push(&voice(PACKET - usize::from(PRE_SKIP))).unwrap();
        let note = ogg::read(&enc.finish().unwrap()).unwrap();
        assert_eq!(note.packets.len(), 1);
        // a few samples more need a second packet
        let mut enc = NoteEncoder::new().unwrap();
        enc.push(&voice(PACKET - usize::from(PRE_SKIP) + 32))
            .unwrap();
        let file = enc.finish().unwrap();
        assert_eq!(ogg::read(&file).unwrap().packets.len(), 2);
        assert_eq!(decode(&file).unwrap().len(), PACKET - 280);
    }

    #[test]
    fn headers_must_be_consistent() {
        let format = |f: &[u8]| match ogg::read(f) {
            Err(NoteError::Format(what)) => what,
            Err(e) => panic!("{e:?}"),
            Ok(_) => panic!("accepted"),
        };
        assert_eq!(format(&ogg::write(&[], 2880, 100)), "ends before it starts");
        // the first page must begin the stream, and only it
        let mut file = Vec::new();
        ogg::page(&mut file, 0, 0, 0, &[b"OpusHead"]);
        assert_eq!(format(&file), "pages out of order");
        // a page that continues a packet when none is open
        let mut file = ogg::write(&[], 2880, 0);
        let last = file.windows(4).rposition(|w| w == b"OggS").unwrap();
        file.truncate(last);
        ogg::raw_page(&mut file, 1 | 4, 2880, 2, &[3], &[1; 3]);
        assert_eq!(format(&file), "pages out of order");
        // an OpusHead of another version, or cut short
        for head in [
            &b"OpusHead\x02\x01\0\0\x80\xbb\0\0\0\0\0"[..],
            &b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0"[..],
        ] {
            let mut file = Vec::new();
            ogg::page(&mut file, 2 | 4, 0, 0, &[head]);
            assert_eq!(format(&file), "not mono Opus");
        }
        assert_eq!(codec::packet_samples(&[]), None);
    }

    #[test]
    fn the_player_adds_the_message_over_the_output() {
        let mut p = Player::new(vec![0.5; FRAME + 100], 1.0);
        assert_eq!(p.duration_ms(), 22);
        let mut out = [0.25f32; FRAME];
        p.mix_into(&mut out);
        assert!(out.iter().all(|&v| v == 0.75));
        assert_eq!(p.position_ms(), 20);
        assert!(!p.done());
        // the end: 100 samples, then silence added; loud sums are clipped
        let mut out = [0.75f32; FRAME];
        p.mix_into(&mut out);
        assert_eq!(out[99], 1.0);
        assert_eq!(out[100], 0.75);
        assert!(p.done());
        assert_eq!(p.position_ms(), 22);
        let mut out = [0.0f32; FRAME];
        p.mix_into(&mut out);
        assert!(out.iter().all(|&v| v == 0.0));
        let mut p = Player::new(vec![-0.75; 10], 1.0);
        let mut out = [-0.5f32; 10];
        p.mix_into(&mut out);
        assert_eq!(out, [-1.0; 10]);
        let mut p = Player::new(vec![0.5; 10], 0.5);
        let mut out = [0.25f32; 10];
        p.mix_into(&mut out);
        assert_eq!(out, [0.5; 10], "quieter");
    }

    #[test]
    fn messages_last_ten_minutes_at_most() {
        assert_eq!(MAX_MS, 600_000);
        assert_eq!(NoteEncoder::new().unwrap().limit, 600 * u64::from(RATE));
    }

    #[test]
    fn recording_stops_at_the_limit() {
        let mut enc = NoteEncoder::new().unwrap();
        enc.limit = u64::from(RATE);
        enc.push(&voice(RATE as usize / 2)).unwrap();
        assert!(!enc.is_full());
        enc.push(&voice(RATE as usize)).unwrap();
        assert!(enc.is_full());
        assert_eq!(enc.duration_ms(), 1000);
        let file = enc.finish().unwrap();
        assert_eq!(decode(&file).unwrap().len(), RATE as usize);
    }

    #[test]
    fn an_empty_recording_is_a_valid_file() {
        let file = NoteEncoder::new().unwrap().finish().unwrap();
        assert_eq!(decode(&file).unwrap(), Vec::<f32>::new());
    }

    #[test]
    fn damaged_files_are_refused() {
        let file = record(&voice(RATE as usize));
        let format = |f: &[u8]| match decode(f) {
            Err(NoteError::Format(what)) => what,
            other => panic!("{other:?}"),
        };
        assert_eq!(format(&file[..file.len() - 1]), "truncated");
        assert_eq!(format(&file[..110]), "truncated");
        assert_eq!(format(b"RIFF....WAVEfmt "), "no Ogg page");
        let mut flipped = file.clone();
        let mid = flipped.len() / 2;
        flipped[mid] ^= 1;
        assert_eq!(format(&flipped), "corrupt page");
        let mut twice = file.clone();
        twice.extend_from_slice(&file);
        assert_eq!(format(&twice), "data after the last page");
        // pages dropped from the middle
        let pages: Vec<usize> = (0..file.len() - 4)
            .filter(|&i| &file[i..i + 4] == b"OggS")
            .collect();
        let mut gap = file[..pages[1]].to_vec();
        gap.extend_from_slice(&file[pages[2]..]);
        assert_eq!(format(&gap), "missing page");
        // stereo, or no tags
        let mut stereo = Vec::new();
        ogg::page(
            &mut stereo,
            2 | 4,
            0,
            0,
            &[b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0"],
        );
        assert_eq!(format(&stereo), "not mono Opus");
        let mut only_head = Vec::new();
        ogg::page(
            &mut only_head,
            2 | 4,
            0,
            0,
            &[b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0"],
        );
        assert_eq!(format(&only_head), "no tags");
    }

    #[test]
    fn a_short_file_cannot_claim_hours_of_audio() {
        // 1-byte packets of 60 ms (TOC only), past the limit
        let toc = vec![0x18u8]; // SILK wideband, 60 ms, one frame
        assert_eq!(codec::packet_samples(&toc), Some(PACKET));
        let n = (MAX_SAMPLES / PACKET as u64 + 10) as usize;
        let packets = vec![toc; n];
        let mut file = Vec::new();
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend_from_slice(&PRE_SKIP.to_le_bytes());
        head.extend_from_slice(b"\x80\xbb\0\0\0\0\0");
        ogg::page(&mut file, 2, 0, 0, &[&head]);
        ogg::page(&mut file, 0, 0, 1, &[b"OpusTags\x06\0\0\0Hearth\0\0\0\0"]);
        for (i, chunk) in packets.chunks(200).enumerate() {
            let refs: Vec<&[u8]> = chunk.iter().map(Vec::as_slice).collect();
            let flags = if (i + 1) * 200 >= n { 4 } else { 0 };
            let granule = ((i + 1) * 200 * PACKET) as u64;
            ogg::page(&mut file, flags, granule, 2 + i as u32, &refs);
        }
        assert!(file.len() < 30_000);
        assert_eq!(decode(&file), Err(NoteError::Format("too long")));
    }

    #[test]
    fn the_longest_recording_decodes() {
        // a recording of exactly `limit` samples is padded to one packet
        // more: accepted, and one packet beyond that is refused
        let limit = 10 * PACKET as u64;
        let mut enc = NoteEncoder::new().unwrap();
        enc.limit = limit;
        enc.push(&voice(limit as usize + 100)).unwrap();
        let file = enc.finish().unwrap();
        assert_eq!(ogg::read(&file).unwrap().packets.len(), 11);
        assert_eq!(decode_within(&file, limit).unwrap().len(), limit as usize);
        assert_eq!(
            decode_within(&file, limit - 1),
            Err(NoteError::Format("too long"))
        );
    }
}
