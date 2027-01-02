//! Our voice in one version, or in two when some of those who listen cannot
//! take the first.

use super::VoiceEncoder;
use crate::{FRAME, codec};
use hearth_proto::media::Version;

/// What an encoder is to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tune {
    /// Opus, b/s.
    pub bitrate: u32,
    /// 20 ms frames per packet.
    pub frames: usize,
    /// The loss to make up for, percent.
    pub loss_pct: u32,
}

/// A packet to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    pub version: Version,
    /// Its first frame, counted from the start: the same for both versions,
    /// so that who goes from one to the other goes on at the same place.
    pub at: u64,
    pub frames: u32,
    pub data: &'a [u8],
}

pub struct VoiceVersions {
    full: VoiceEncoder,
    /// Made when it is first needed.
    light: Option<VoiceEncoder>,
    /// Frames sent so far, silence included.
    sent: u64,
}

impl VoiceVersions {
    /// With the settings that the codec refused ([`VoiceEncoder::new`]).
    pub fn new() -> codec::Result<(Self, Vec<(i32, codec::Error)>)> {
        let (full, refused) = VoiceEncoder::new()?;
        let new = Self {
            full,
            light: None,
            sent: 0,
        };
        Ok((new, refused))
    }

    /// Smoothed level of the last frames (RMS, 0..1).
    pub fn level(&self) -> f32 {
        self.full.level()
    }

    /// Takes 20 ms from the microphone, and gives `out` what there is to send,
    /// if `send`.
    pub fn process(
        &mut self,
        pcm: &[f32; FRAME],
        send: bool,
        tune: Tune,
        light: Option<Tune>,
        mut out: impl FnMut(Packet),
    ) -> codec::Result<()> {
        if light.is_some() && self.light.is_none() {
            self.light = Some(VoiceEncoder::new()?.0);
        }
        self.sent += u64::from(send);
        let sent = self.sent;
        let mut with = |enc: &mut VoiceEncoder, tune: Option<Tune>, version| {
            if let Some(t) = tune {
                enc.set_bitrate(t.bitrate);
                enc.set_packet_frames(t.frames);
            }
            let loss = tune.map_or(0, |t| t.loss_pct);
            let made = enc.process(pcm, send && tune.is_some(), loss)?;
            if let Some((data, frames)) = made {
                out(Packet {
                    version,
                    at: sent - frames as u64,
                    frames: frames as u32,
                    data,
                });
            }
            Ok(())
        };
        let first = match light {
            Some(_) => Version::Full,
            None => Version::Only,
        };
        with(&mut self.full, Some(tune), first)?;
        match &mut self.light {
            Some(enc) => with(enc, light, Version::Light),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RATE;
    use crate::pipeline::{Mixer, rms};
    use std::time::Duration;
    use web_time::Instant;

    const TUNE: Tune = Tune {
        bitrate: 48_000,
        frames: 1,
        loss_pct: 0,
    };
    const LIGHT: Tune = Tune {
        bitrate: 8_000,
        frames: 3,
        loss_pct: 10,
    };

    fn buzz(n: u64) -> [f32; FRAME] {
        let step = 150.0 / RATE as f32;
        std::array::from_fn(|i| ((n as usize * FRAME + i) as f32 * step).fract() * 0.4 - 0.2)
    }

    type Made = Vec<(Version, u64, u32)>;

    fn go(v: &mut VoiceVersions, n: u64, send: bool, light: Option<Tune>) -> Made {
        let mut made = vec![];
        let note = |p: Packet| made.push((p.version, p.at, p.frames));
        v.process(&buzz(n), send, TUNE, light, note).unwrap();
        made
    }

    #[test]
    fn the_light_version_is_made_on_demand_on_the_same_timeline() {
        use Version::{Full, Light, Only};
        let (mut v, _) = VoiceVersions::new().unwrap();
        assert_eq!(go(&mut v, 0, true, None), [(Only, 0, 1)]);
        assert!(v.light.is_none() && (0.001..0.5).contains(&v.level()));
        assert_eq!(go(&mut v, 1, true, Some(LIGHT)), [(Full, 1, 1)]);
        assert_eq!(go(&mut v, 2, true, Some(LIGHT)), [(Full, 2, 1)]);
        // muted: what was waiting is gone, and no time goes by
        assert_eq!(go(&mut v, 3, false, Some(LIGHT)), []);
        assert_eq!(go(&mut v, 4, true, Some(LIGHT)), [(Full, 3, 1)]);
        assert_eq!(go(&mut v, 5, true, Some(LIGHT)), [(Full, 4, 1)]);
        let both = [(Full, 5, 1), (Light, 3, 3)];
        assert_eq!(go(&mut v, 6, true, Some(LIGHT)), both);
        // nobody needs it any more, then someone does: it starts afresh
        assert_eq!(go(&mut v, 7, true, Some(LIGHT)), [(Full, 6, 1)]);
        assert_eq!(go(&mut v, 8, true, None), [(Only, 7, 1)]);
        assert_eq!(go(&mut v, 9, true, Some(LIGHT)).len(), 1);
        assert_eq!(go(&mut v, 10, true, Some(LIGHT)).len(), 1);
        assert_eq!(go(&mut v, 11, true, Some(LIGHT))[1], (Light, 8, 3));
    }

    #[test]
    fn going_from_one_version_to_the_other_is_hardly_heard() {
        let (mut v, _) = VoiceVersions::new().unwrap();
        let mut mixer = Mixer::<u8>::new(|_| 5).unwrap();
        let start = Instant::now();
        let mut quiet = 0;
        for n in 0..300u64 {
            let now = start + Duration::from_millis(20 * n);
            // light from the second second to the third
            let light = (100..200).contains(&n);
            let listen = |p: Packet| {
                if p.version.is_light() == light {
                    mixer.push_at(now, 1, p.at, p.data.to_vec());
                }
            };
            v.process(&buzz(n), true, TUNE, Some(LIGHT), listen)
                .unwrap();
            let mut heard = [0.0; FRAME];
            mixer.mix_at(now, &mut heard, false);
            quiet += u32::from(n > 10 && rms(&heard) < 0.02);
        }
        let r = mixer.recovered;
        assert!(quiet <= 2 && r.concealed <= 8, "{quiet} quiet, {r:?}");
        // and it is no later than at first
        assert!(mixer.streams[&1].queued() <= 5);
    }

    #[test]
    fn each_version_has_its_rate() {
        let (mut v, _) = VoiceVersions::new().unwrap();
        let mut bytes = [0, 0];
        for n in 0..150 {
            let count = |p: Packet| bytes[usize::from(p.version.is_light())] += p.data.len();
            v.process(&buzz(n), true, TUNE, Some(LIGHT), count).unwrap();
        }
        // in 3 s
        assert!(bytes[0] > 2 * bytes[1], "{bytes:?}");
        assert!((1_500..5_000).contains(&bytes[1]), "{bytes:?}");
    }
}
