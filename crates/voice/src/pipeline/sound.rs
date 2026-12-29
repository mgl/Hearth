//! The sound of a shared screen: music and films as much as voices.

use super::MAX_OPUS_BYTES;
use super::stream::is_dtx;
use crate::codec::{self, Encoder};
use crate::{FRAME, RATE, ctl};

/// Frames per packet: 40 ms, since a little delay beside the picture is not
/// heard, and headers cost as much as a third of the sound.
const PER_PACKET: usize = 2;
/// Peak under which a sound counts as silence (-80 dBFS), as when nothing
/// plays.
const SILENCE: f32 = 0.0001;

/// Sound in, packets out, for [`super::Mixer`] like those of a voice.
pub struct SoundEncoder {
    enc: Encoder,
    bitrate: u32,
    pending: [f32; PER_PACKET * FRAME],
    filled: usize,
    packet: [u8; MAX_OPUS_BYTES],
    silent: bool,
}

impl SoundEncoder {
    pub fn new() -> codec::Result<Self> {
        let mut enc = Encoder::new_audio(RATE as i32)?;
        enc.set(ctl::VBR, 1)?;
        enc.set(ctl::COMPLEXITY, 10)?;
        Ok(Self {
            enc,
            bitrate: 0,
            pending: [0.0; PER_PACKET * FRAME],
            filled: 0,
            packet: [0; MAX_OPUS_BYTES],
            silent: true,
        })
    }

    /// Whether the last thing told was that nothing plays.
    pub fn is_silent(&self) -> bool {
        self.silent && self.filled == 0
    }

    /// 20 ms of mono sound, at a rate in b/s: the packet to send, and the
    /// number of frames in it. Of a silence, only the first packet is, almost
    /// empty: it tells that nothing plays.
    pub fn process(
        &mut self,
        pcm: &[f32; FRAME],
        bitrate: u32,
    ) -> codec::Result<Option<(&[u8], usize)>> {
        self.pending[self.filled * FRAME..][..FRAME].copy_from_slice(pcm);
        self.filled += 1;
        if self.filled < PER_PACKET {
            return Ok(None);
        }
        self.filled = 0;
        let silent = self.pending.iter().all(|s| s.abs() < SILENCE);
        let before = std::mem::replace(&mut self.silent, silent);
        if silent {
            // CELT, the whole band, two frames of 20 ms: without any content
            self.packet[0] = 0xF9;
            debug_assert!(is_dtx(&self.packet[..1]));
            return Ok((!before).then_some((&self.packet[..1], PER_PACKET)));
        }
        if bitrate != self.bitrate {
            self.enc.set(ctl::BITRATE, bitrate as i32)?;
            self.bitrate = bitrate;
        }
        let n = self.enc.encode_float(&self.pending, &mut self.packet)?;
        Ok(Some((&self.packet[..n], PER_PACKET)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{Mixer, rms};
    use std::time::Duration;
    use web_time::Instant;

    fn tone(n: usize, volume: f32) -> [f32; FRAME] {
        // on frames of a whole number of periods
        let step = 440.0 * std::f32::consts::TAU / RATE as f32;
        std::array::from_fn(|i| ((n * FRAME + i) as f32 * step).sin() * volume)
    }

    #[test]
    fn what_plays_is_heard_and_silence_costs_nothing() {
        let mut enc = SoundEncoder::new().unwrap();
        let mut mixer = Mixer::<u8>::new(|_| 5).unwrap();
        let (start, mut counter, mut bytes, mut sent) = (Instant::now(), 0, 0, Vec::new());
        let mut levels = Vec::new();
        assert!(enc.is_silent());
        // a second of silence, one of sound, one of silence
        for n in 0..150 {
            let volume = if (50..100).contains(&n) { 0.25 } else { 0.0 };
            if let Some((p, frames)) = enc.process(&tone(n, volume), 64_000).unwrap() {
                assert_eq!((frames, codec::packet_frames(p)), (2, 2));
                bytes += p.len();
                sent.push(n);
                mixer.push_at(
                    start + 20 * n as u32 * Duration::from_millis(1),
                    0,
                    counter,
                    p.to_vec(),
                );
                counter += 2;
            }
            let mut out = [0.0; FRAME];
            mixer.mix_at(
                start + 20 * n as u32 * Duration::from_millis(1),
                &mut out,
                false,
            );
            levels.push(rms(&out));
        }
        // each second frame, and the first packet of the silence after
        let expected: Vec<usize> = (51..=101).step_by(2).collect();
        assert_eq!(sent, expected);
        assert!(enc.is_silent());
        assert!((5000..11_000).contains(&bytes), "64 kb/s: {bytes}");
        let heard = |l: &f32| (0.16..0.19).contains(l);
        let count = levels.iter().filter(|l| heard(l)).count();
        assert!((40..=50).contains(&count), "{count}: {levels:?}");
        assert!(levels[..50].iter().chain(&levels[125..]).all(|l| *l < 0.01));
        assert_eq!(mixer.recovered.concealed, 0);
    }

    #[test]
    fn it_is_silent_once_it_told_so() {
        let mut enc = SoundEncoder::new().unwrap();
        let mut hear = |volume| {
            let told = enc.process(&[volume; FRAME], 64_000).unwrap().is_some();
            (told, enc.is_silent())
        };
        assert_eq!(hear(0.0), (false, false), "half a packet");
        assert_eq!(hear(0.0), (false, true));
        // the least that is a sound
        assert_eq!(hear(SILENCE), (false, false));
        assert_eq!(hear(SILENCE), (true, false));
        assert_eq!(hear(SILENCE / 2.0), (false, false));
        assert_eq!(hear(SILENCE / 2.0), (true, true));
    }

    #[test]
    fn the_rate_is_followed() {
        let mut enc = SoundEncoder::new().unwrap();
        let mut noise = 1u32;
        let mut second = |bps| -> usize {
            let mut frame = || {
                let f = std::array::from_fn(|_| {
                    noise ^= noise << 13;
                    noise ^= noise >> 17;
                    noise ^= noise << 5;
                    noise as f32 / u32::MAX as f32 - 0.5
                });
                enc.process(&f, bps).unwrap().map_or(0, |(p, _)| p.len())
            };
            (0..50).map(|_| frame()).sum()
        };
        let (high, low) = (second(64_000), second(24_000));
        assert!((6000..11_000).contains(&high) && low < 4500, "{high} {low}");
    }
}
