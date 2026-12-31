//! What is done to the voice before it is encoded: echo, noise and level. A
//! phone does it itself, on the way to its app.

use super::*;

#[cfg(not(sound_devices))]
pub(super) struct Processing;

#[cfg(not(sound_devices))]
impl Processing {
    pub(super) fn new(_media: &MediaShared, _mic: bool) -> Self {
        Self
    }

    pub(super) fn run(
        &mut self,
        _media: &MediaShared,
        _pcm: &mut [f32; FRAME],
        far: &mut rtrb::Consumer<f32>,
        _queued_ms: u32,
        _process: bool,
    ) {
        if let Ok(all) = far.read_chunk(far.slots()) {
            all.commit_all();
        }
    }

    pub(super) fn log_stats(&mut self) {}
}

#[cfg(sound_devices)]
pub(super) use computer::Processing;

#[cfg(sound_devices)]
mod computer {
    use super::*;
    use crate::api::VoiceSettings;
    use hearth_dsp::{CaptureProcessor, FRAME as SUB, Settings};

    const _: () = assert!(FRAME.is_multiple_of(SUB));

    pub(in super::super) struct Processing {
        mic: bool,
        dsp: CaptureProcessor,
        last_stats: Instant,
    }

    impl Processing {
        pub(in super::super) fn new(media: &MediaShared, mic: bool) -> Self {
            let settings = settings(media, mic);
            log(settings);
            Self {
                mic,
                dsp: CaptureProcessor::new(settings),
                last_stats: Instant::now(),
            }
        }

        /// `far` is what was played meanwhile, `queued_ms` how much of it is
        /// still to be heard. Nothing but the echo is followed unless
        /// `process`.
        pub(in super::super) fn run(
            &mut self,
            media: &MediaShared,
            pcm: &mut [f32; FRAME],
            far: &mut rtrb::Consumer<f32>,
            queued_ms: u32,
            process: bool,
        ) {
            let settings = settings(media, self.mic);
            if settings != self.dsp.settings() {
                self.dsp.set_settings(settings);
                log(settings);
            }
            // the reference first (everything played so far), then the
            // microphone, 10 ms at a time
            let mut far_frame = [0f32; SUB];
            while far.slots() >= SUB {
                read_into(far, &mut far_frame);
                self.dsp.render(&far_frame);
            }
            // reference -> speaker: the playout queue, plus device and capture
            // buffering; AEC3 refines this itself
            self.dsp.set_delay_ms(queued_ms as i32 + 30);
            for sub in pcm.as_chunks_mut::<SUB>().0 {
                if let Err(e) = self.dsp.capture(sub, process) {
                    tracing::warn!("voice processing: {e:#}");
                }
            }
        }

        /// Now and then.
        pub(in super::super) fn log_stats(&mut self) {
            if self.last_stats.elapsed() <= Duration::from_secs(5) {
                return;
            }
            self.last_stats = Instant::now();
            let s = self.dsp.stats();
            tracing::debug!(
                "voice processing: echo removed {} dB (delay {} ms), speech/noise {} dB",
                s.erle_db.map_or("-".into(), |v| format!("{v:.0}")),
                s.echo_delay_ms.map_or("-".into(), |v| v.to_string()),
                s.snr_db.map_or("-".into(), |v| format!("{v:.0}")),
            );
        }
    }

    /// The user's choices, as last stored by the engine; nothing for an app
    /// that lends its own devices.
    fn settings(media: &MediaShared, mic: bool) -> Settings {
        let v = VoiceSettings::from_bits(media.voice.load(Ordering::Relaxed));
        let ours = !lent::is_used();
        Settings {
            echo_cancellation: v.echo_cancellation && ours,
            // its networks take memory
            noise_suppression: v.noise_suppression && mic && ours,
            auto_gain: v.auto_gain && ours,
        }
    }

    fn log(s: Settings) {
        tracing::info!(
            "audio: echo cancellation {}, noise suppression {}, gain control {}",
            on_off(s.echo_cancellation),
            on_off(s.noise_suppression),
            on_off(s.auto_gain),
        );
    }

    fn on_off(b: bool) -> &'static str {
        if b { "on" } else { "off" }
    }
}
