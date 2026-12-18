//! Real-time audio: capture -> Opus -> seal -> QUIC datagram, and
//! datagram -> open -> jitter buffer -> Opus (FEC/PLC) -> mixer -> playback.
//!
//! Threads: the cpal device callbacks only touch wait-free SPSC ring buffers
//! (`rtrb`), never locks or allocations. Encoding and mixing run on dedicated
//! threads woken by the callbacks.

use crate::api::Event;
use crate::media::MediaShared;
use anyhow::{Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const RATE: u32 = 48_000;
/// 20 ms frames: best quality/overhead trade-off for Opus VoIP.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const FRAME: usize = 960;

pub struct AudioEngine {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for t in &self.threads {
            t.thread().unpark();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(not(feature = "audio"))]
impl AudioEngine {
    pub fn start(_media: Arc<MediaShared>, _events: async_channel::Sender<Event>) -> Result<Self> {
        Err(anyhow!("audio support not compiled in"))
    }
}

#[cfg(feature = "audio")]
mod imp {
    use super::*;
    use crate::codec;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SizedSample};
    use hearth_proto::IdentityKey;
    use opusic_sys as ffi;
    use std::collections::{BTreeMap, HashMap};
    use std::time::{Duration, Instant};

    /// Linear resampler (device rate <-> 48 kHz) for devices that cannot run at 48 kHz.
    struct Resampler {
        step: f64,
        pos: f64,
        prev: f32,
    }

    impl Resampler {
        fn new(from: u32, to: u32) -> Option<Self> {
            (from != to).then(|| Self {
                step: from as f64 / to as f64,
                pos: 0.0,
                prev: 0.0,
            })
        }
        fn process(&mut self, x: f32, mut out: impl FnMut(f32)) {
            // emit every output sample whose position falls in [prev, x)
            while self.pos < 1.0 {
                out(self.prev + (x - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = x;
        }
    }

    fn pick_config(
        ranges: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
        default: cpal::SupportedStreamConfig,
    ) -> cpal::SupportedStreamConfig {
        let mut best: Option<cpal::SupportedStreamConfig> = None;
        for r in ranges {
            let fmt_ok = matches!(
                r.sample_format(),
                cpal::SampleFormat::F32 | cpal::SampleFormat::I16
            );
            if fmt_ok && r.min_sample_rate() <= RATE && r.max_sample_rate() >= RATE {
                let c = r.with_sample_rate(RATE);
                let better = match &best {
                    None => true,
                    // prefer f32 and fewer channels
                    Some(b) => {
                        (c.sample_format() == cpal::SampleFormat::F32
                            && b.sample_format() != cpal::SampleFormat::F32)
                            || (c.sample_format() == b.sample_format()
                                && c.channels() < b.channels())
                    }
                };
                if better {
                    best = Some(c);
                }
            }
        }
        best.unwrap_or(default)
    }

    fn stream_config(sc: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
        let mut c = sc.config();
        // 10 ms device buffers when the backend allows it: low latency
        let want = sc.sample_rate() / 100;
        if let cpal::SupportedBufferSize::Range { min, max } = sc.buffer_size() {
            if *min <= want && want <= *max {
                c.buffer_size = cpal::BufferSize::Fixed(want);
            }
        }
        c
    }

    fn build_input<T>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        mut prod: rtrb::Producer<f32>,
        wake: std::thread::Thread,
    ) -> Result<cpal::Stream>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let ch = cfg.channels as usize;
        let mut rs = Resampler::new(cfg.sample_rate, RATE);
        let s = dev.build_input_stream::<T, _, _>(
            cfg,
            move |data: &[T], _| {
                for frame in data.chunks_exact(ch) {
                    let mut acc = 0.0f32;
                    for &x in frame {
                        acc += x.to_sample::<f32>();
                    }
                    let v = acc / ch as f32;
                    match rs.as_mut() {
                        Some(r) => r.process(v, |y| {
                            let _ = prod.push(y);
                        }),
                        None => {
                            let _ = prod.push(v);
                        }
                    }
                }
                if prod.buffer().capacity() - prod.slots() >= FRAME {
                    wake.unpark();
                }
            },
            |e| tracing::warn!("input stream error: {e}"),
            None,
        )?;
        Ok(s)
    }

    fn build_output<T>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        mut cons: rtrb::Consumer<f32>,
        wake: std::thread::Thread,
    ) -> Result<cpal::Stream>
    where
        T: SizedSample + FromSample<f32>,
    {
        let ch = cfg.channels as usize;
        // 48 kHz -> device rate
        let step = RATE as f64 / cfg.sample_rate as f64;
        let mut pos = 0.0f64;
        let (mut a, mut b) = (0.0f32, 0.0f32);
        let resample = cfg.sample_rate != RATE;
        let s = dev.build_output_stream::<T, _, _>(
            cfg,
            move |data: &mut [T], _| {
                for frame in data.chunks_exact_mut(ch) {
                    let v = if resample {
                        while pos >= 1.0 {
                            a = b;
                            b = cons.pop().unwrap_or(0.0);
                            pos -= 1.0;
                        }
                        let y = a + (b - a) * pos as f32;
                        pos += step;
                        y
                    } else {
                        cons.pop().unwrap_or(0.0)
                    };
                    let s = T::from_sample(v);
                    for o in frame.iter_mut() {
                        *o = s;
                    }
                }
                wake.unpark();
            },
            |e| tracing::warn!("output stream error: {e}"),
            None,
        )?;
        Ok(s)
    }

    impl AudioEngine {
        pub fn start(
            media: Arc<MediaShared>,
            events: async_channel::Sender<Event>,
        ) -> Result<Self> {
            let stop = Arc::new(AtomicBool::new(false));
            let (cap_prod, cap_cons) = rtrb::RingBuffer::<f32>::new(RATE as usize / 5);
            let (out_prod, out_cons) = rtrb::RingBuffer::<f32>::new(RATE as usize / 5);

            let enc = {
                let (media, stop) = (media.clone(), stop.clone());
                std::thread::Builder::new()
                    .name("hearth-audio-enc".into())
                    .spawn(move || encoder_thread(media, stop, cap_cons))?
            };
            let mix = {
                let (media, stop, events) = (media.clone(), stop.clone(), events.clone());
                std::thread::Builder::new()
                    .name("hearth-audio-mix".into())
                    .spawn(move || mixer_thread(media, stop, out_prod, events))?
            };
            *media.mixer_thread.lock() = Some(mix.thread().clone());

            // cpal streams are !Send on some platforms: own them on a dedicated thread.
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            let io = {
                let stop = stop.clone();
                let (enc_t, mix_t) = (enc.thread().clone(), mix.thread().clone());
                std::thread::Builder::new()
                    .name("hearth-audio-io".into())
                    .spawn(move || {
                        let r = (|| -> Result<(cpal::Stream, cpal::Stream)> {
                            let host = cpal::default_host();
                            let idev = host
                                .default_input_device()
                                .ok_or_else(|| anyhow!("no microphone found"))?;
                            let odev = host
                                .default_output_device()
                                .ok_or_else(|| anyhow!("no audio output found"))?;
                            let ic = pick_config(
                                idev.supported_input_configs()?,
                                idev.default_input_config()?,
                            );
                            let oc = pick_config(
                                odev.supported_output_configs()?,
                                odev.default_output_config()?,
                            );
                            let istream = match ic.sample_format() {
                                cpal::SampleFormat::I16 => {
                                    build_input::<i16>(&idev, stream_config(&ic), cap_prod, enc_t)?
                                }
                                _ => {
                                    build_input::<f32>(&idev, stream_config(&ic), cap_prod, enc_t)?
                                }
                            };
                            let ostream = match oc.sample_format() {
                                cpal::SampleFormat::I16 => {
                                    build_output::<i16>(&odev, stream_config(&oc), out_cons, mix_t)?
                                }
                                _ => {
                                    build_output::<f32>(&odev, stream_config(&oc), out_cons, mix_t)?
                                }
                            };
                            istream.play()?;
                            ostream.play()?;
                            Ok((istream, ostream))
                        })();
                        match r {
                            Ok(streams) => {
                                let _ = ready_tx.send(Ok(()));
                                while !stop.load(Ordering::Acquire) {
                                    std::thread::park_timeout(Duration::from_millis(250));
                                }
                                drop(streams);
                            }
                            Err(e) => {
                                let _ = ready_tx.send(Err(format!("{e:#}")));
                            }
                        }
                    })?
            };
            let engine = AudioEngine {
                stop,
                threads: vec![enc, mix, io],
            };
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(engine),
                Ok(Err(e)) => Err(anyhow!(e)),
                Err(_) => Err(anyhow!("audio device initialisation timed out")),
            }
        }
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Largest Opus payload that still fits a sealed media datagram.
    const MAX_OPUS_BYTES: usize =
        hearth_proto::media::MAX_MEDIA_PACKET - hearth_proto::media::HEADER_LEN - 16;
    /// Up to 1 s of Deep Redundancy (in 10 ms units); the encoder spends bits
    /// on it according to the expected loss rate.
    const DRED_FRAMES_10MS: i32 = 100;

    /// Expected-loss hint for the encoder: never below 5 % so a little
    /// FEC/DRED is always there for the first lost packet, at most 30 %.
    fn loss_hint(rx_loss_pct: u32) -> i32 {
        (5 + rx_loss_pct as i32 * 3 / 2).clamp(5, 30)
    }

    fn encoder_thread(
        media: Arc<MediaShared>,
        stop: Arc<AtomicBool>,
        mut cons: rtrb::Consumer<f32>,
    ) {
        let mut enc = match codec::Encoder::new_voip(RATE as i32) {
            Ok(e) => e,
            Err(e) => {
                tracing::error!("opus encoder: {e}");
                return;
            }
        };
        let mut loss = loss_hint(0);
        for (req, v) in [
            (ffi::OPUS_SET_BITRATE_REQUEST, 48_000),
            (ffi::OPUS_SET_VBR_REQUEST, 1),
            (ffi::OPUS_SET_INBAND_FEC_REQUEST, 1),
            (ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, loss),
            (ffi::OPUS_SET_DRED_DURATION_REQUEST, DRED_FRAMES_10MS),
            (ffi::OPUS_SET_DTX_REQUEST, 1),
            (ffi::OPUS_SET_COMPLEXITY_REQUEST, 10),
            (ffi::OPUS_SET_SIGNAL_REQUEST, ffi::OPUS_SIGNAL_VOICE),
        ] {
            if let Err(e) = enc.set(req, v) {
                tracing::warn!("opus encoder ctl {req}: {e}");
            }
        }
        tracing::info!("audio: {} (DRED, OSCE)", codec::version());
        let mut pcm = [0f32; FRAME];
        let mut packet = [0u8; MAX_OPUS_BYTES];
        let mut sealed = Vec::with_capacity(1500);
        let mut level = 0f32;
        let mut frames = 0u32;
        while !stop.load(Ordering::Acquire) {
            if cons.slots() < FRAME {
                std::thread::park_timeout(Duration::from_millis(20));
                continue;
            }
            let Ok(chunk) = cons.read_chunk(FRAME) else {
                continue;
            };
            let (a, b) = chunk.as_slices();
            pcm[..a.len()].copy_from_slice(a);
            pcm[a.len()..].copy_from_slice(b);
            chunk.commit_all();
            let muted = media.muted.load(Ordering::Relaxed);
            level = level * 0.6 + rms(&pcm) * 0.4;
            media.mic_level.store(
                if muted { 0f32 } else { level }.to_bits(),
                Ordering::Relaxed,
            );
            if muted || !media.active.load(Ordering::Acquire) {
                continue;
            }
            frames = frames.wrapping_add(1);
            if frames % 50 == 0 {
                // once a second: follow the observed network loss
                let hint = loss_hint(media.rx_loss_pct.load(Ordering::Relaxed));
                if hint != loss
                    && enc
                        .set(ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, hint)
                        .is_ok()
                {
                    loss = hint;
                }
            }
            match enc.encode_float(&pcm, &mut packet) {
                // <= 2 bytes: DTX silence frame, nothing worth sending
                Ok(n) if n > 2 => {
                    media.send_frame(&packet[..n], &mut sealed);
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("opus encode: {e}"),
            }
        }
    }

    /// Jitter buffer per talker. A missing frame is rebuilt, in order of
    /// quality, from the in-band FEC of the next packet, from the Deep
    /// Redundancy of the next packet that arrived (bursts up to 1 s), or by
    /// neural packet-loss concealment. The playout delay grows with the
    /// observed loss (so DRED has later packets to recover from) and only
    /// changes between talk spurts, never mid-sentence.
    struct Stream {
        dec: codec::Decoder,
        dred: codec::Dred,
        /// Packet whose DRED is currently decoded in `dred`, and how many
        /// samples before it that redundancy covers.
        dred_from: Option<(u64, i32)>,
        buf: BTreeMap<u64, Vec<u8>>,
        next: Option<u64>,
        playing: bool,
        last_rx: Instant,
        level: f32,
        /// Moving average of the fraction of frames missing at playout.
        loss: f32,
        /// Playout delay (frames) applied at the start of each talk spurt.
        target: usize,
    }

    const MIN_DELAY: usize = 2; // 40 ms
    const MAX_DELAY: usize = 6; // 120 ms under heavy loss
    const MAX_EXTRA: usize = 6; // trim when > target + 120 ms is queued
    const MAX_DRED_GAP: u64 = 50; // 1 s

    enum Outcome {
        Decoded,
        Fec,
        Dred,
        Concealed,
    }

    impl Stream {
        fn new(complexity: i32) -> Option<Self> {
            let mut dec = codec::Decoder::new_mono(RATE as i32).ok()?;
            // >= 5: neural PLC, 6: LACE, 7: NoLACE speech enhancement
            let _ = dec.set(ffi::OPUS_SET_COMPLEXITY_REQUEST, complexity);
            // blind bandwidth extension of wideband speech to 48 kHz
            let _ = dec.set(ffi::OPUS_SET_OSCE_BWE_REQUEST, 1);
            Some(Self {
                dec,
                dred: codec::Dred::new().ok()?,
                dred_from: None,
                buf: BTreeMap::new(),
                next: None,
                playing: false,
                last_rx: Instant::now(),
                level: 0.0,
                loss: 0.0,
                target: MIN_DELAY,
            })
        }

        fn push(&mut self, counter: u64, p: Vec<u8>) {
            if self.next.is_some_and(|n| counter < n) {
                return; // too late
            }
            self.buf.insert(counter, p);
            while self.buf.len() > 64 {
                self.buf.pop_first();
            }
            self.last_rx = Instant::now();
        }

        fn adapt_delay(&mut self) {
            self.target = (MIN_DELAY
                + (self.loss > 0.01) as usize
                + (self.loss > 0.03) as usize
                + (self.loss > 0.06) as usize
                + (self.loss > 0.12) as usize)
                .min(MAX_DELAY);
        }

        fn pull(
            &mut self,
            dred_dec: &mut codec::DredDecoder,
            out: &mut [f32; FRAME],
        ) -> Option<Outcome> {
            if !self.playing {
                // start a talk spurt once the delay is reached, or when a short
                // utterance has been waiting longer than the delay itself
                let waited =
                    self.last_rx.elapsed() > Duration::from_millis(20 * self.target as u64);
                if self.buf.is_empty() || (self.buf.len() < self.target && !waited) {
                    return None;
                }
                self.playing = true;
                self.next = self.buf.keys().next().copied();
            }
            if self.buf.len() > self.target + MAX_EXTRA {
                while self.buf.len() > self.target {
                    self.buf.pop_first();
                }
                self.next = self.buf.keys().next().copied();
            }
            let n = self.next?;
            let r = if let Some(p) = self.buf.remove(&n) {
                self.loss *= 0.995;
                self.dec
                    .decode_float(Some(&p), out, false)
                    .map(|_| Outcome::Decoded)
            } else if self.buf.is_empty() && self.last_rx.elapsed() > Duration::from_millis(250) {
                // talker went silent (DTX) or left: stop, re-tune the delay
                self.playing = false;
                self.next = None;
                self.dred_from = None;
                self.dec.reset();
                self.adapt_delay();
                return None;
            } else {
                self.loss = self.loss * 0.995 + 0.005;
                self.recover(n, dred_dec, out)
            };
            self.next = Some(n + 1);
            r.ok()
        }

        fn recover(
            &mut self,
            n: u64,
            dred_dec: &mut codec::DredDecoder,
            out: &mut [f32; FRAME],
        ) -> codec::Result<Outcome> {
            let Some((&t, p)) = self.buf.range(n + 1..).next() else {
                return self
                    .dec
                    .decode_float(None, out, false)
                    .map(|_| Outcome::Concealed);
            };
            let gap = t - n; // frames between the lost one and the next packet we hold
            if gap == 1 && codec::packet_has_lbrr(p) {
                return self
                    .dec
                    .decode_float(Some(p), out, true)
                    .map(|_| Outcome::Fec);
            }
            if gap <= MAX_DRED_GAP {
                let offset = (gap as usize * FRAME) as i32;
                let covered = match self.dred_from {
                    Some((from, covered)) if from == t => covered,
                    _ => {
                        // first frame of this gap: decode all the history we need at once
                        let covered = dred_dec
                            .parse(&mut self.dred, p, offset, RATE as i32)
                            .unwrap_or(0);
                        self.dred_from = Some((t, covered));
                        covered
                    }
                };
                if covered >= offset {
                    return self
                        .dec
                        .decode_dred(&self.dred, offset, out)
                        .map(|_| Outcome::Dred);
                }
            }
            self.dec
                .decode_float(None, out, false)
                .map(|_| Outcome::Concealed)
        }
    }

    /// Decoder complexity for a call of this size: NoLACE for small calls,
    /// lighter enhancement as the number of simultaneous talkers grows.
    fn decoder_complexity(streams: usize) -> i32 {
        match streams {
            0..=6 => 7,
            7..=16 => 6,
            _ => 5,
        }
    }

    fn mixer_thread(
        media: Arc<MediaShared>,
        stop: Arc<AtomicBool>,
        mut prod: rtrb::Producer<f32>,
        events: async_channel::Sender<Event>,
    ) {
        let mut streams: HashMap<IdentityKey, Stream> = HashMap::new();
        let mut mix = [0f32; FRAME];
        let mut tmp = [0f32; FRAME];
        let mut last_levels = Instant::now();
        let target_fill = FRAME * 2; // 40 ms queued at the device
        let mut incoming = Vec::new();
        let mut dred_dec = match codec::DredDecoder::new() {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("opus DRED decoder: {e}");
                return;
            }
        };
        let mut last_loss_report = Instant::now();
        while !stop.load(Ordering::Acquire) {
            std::mem::swap(&mut incoming, &mut *media.inbox.lock());
            for f in incoming.drain(..) {
                if let Some(s) = match streams.get_mut(&f.sender) {
                    Some(s) => Some(s),
                    None => {
                        let complexity = decoder_complexity(streams.len() + 1);
                        Stream::new(complexity).map(|s| streams.entry(f.sender).or_insert(s))
                    }
                } {
                    s.push(f.counter, f.payload);
                }
            }
            let queued = prod.buffer().capacity() - prod.slots();
            if queued < target_fill && prod.slots() >= FRAME {
                mix.fill(0.0);
                let deaf = media.deafened.load(Ordering::Relaxed);
                for s in streams.values_mut() {
                    let outcome = s.pull(&mut dred_dec, &mut tmp);
                    match outcome {
                        Some(Outcome::Fec) => media.frames_fec.fetch_add(1, Ordering::Relaxed),
                        Some(Outcome::Dred) => media.frames_dred.fetch_add(1, Ordering::Relaxed),
                        Some(Outcome::Concealed) => {
                            media.frames_concealed.fetch_add(1, Ordering::Relaxed)
                        }
                        _ => 0,
                    };
                    if outcome.is_some() {
                        s.level = s.level * 0.6 + rms(&tmp) * 0.4;
                        if !deaf {
                            for (m, t) in mix.iter_mut().zip(tmp.iter()) {
                                *m += *t;
                            }
                        }
                    } else {
                        s.level *= 0.6;
                    }
                }
                // soft limiter: transparent below ~0.5, never clips
                for m in mix.iter_mut() {
                    let x = *m;
                    *m = if x.abs() <= 0.5 {
                        x
                    } else {
                        x.signum() * (0.5 + 0.5 * ((x.abs() - 0.5) * 2.0).tanh())
                    };
                }
                if let Ok(mut chunk) = prod.write_chunk_uninit(FRAME) {
                    let (a, b) = chunk.as_mut_slices();
                    for (dst, src) in a.iter_mut().chain(b.iter_mut()).zip(mix.iter()) {
                        dst.write(*src);
                    }
                    unsafe { chunk.commit_all() };
                }
                streams.retain(|_, s| s.last_rx.elapsed() < Duration::from_secs(10));
                continue;
            }
            if last_loss_report.elapsed() > Duration::from_millis(500) {
                last_loss_report = Instant::now();
                let worst = streams
                    .values()
                    .filter(|s| s.last_rx.elapsed() < Duration::from_secs(3))
                    .map(|s| s.loss)
                    .fold(0f32, f32::max);
                media
                    .rx_loss_pct
                    .store((worst * 100.0).round() as u32, Ordering::Relaxed);
            }
            if last_levels.elapsed() > Duration::from_millis(100) {
                last_levels = Instant::now();
                let mut levels: Vec<(Option<IdentityKey>, f32)> = streams
                    .iter()
                    .map(|(k, s)| (Some(*k), (s.level * 4.0).min(1.0)))
                    .collect();
                levels.push((
                    None,
                    (f32::from_bits(media.mic_level.load(Ordering::Relaxed)) * 4.0).min(1.0),
                ));
                let _ = events.try_send(Event::Levels(levels));
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }
}
