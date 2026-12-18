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
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SizedSample};
    use hearth_proto::IdentityKey;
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
            (from != to).then(|| Self { step: from as f64 / to as f64, pos: 0.0, prev: 0.0 })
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
            let fmt_ok = matches!(r.sample_format(), cpal::SampleFormat::F32 | cpal::SampleFormat::I16);
            if fmt_ok && r.min_sample_rate() <= RATE && r.max_sample_rate() >= RATE {
                let c = r.with_sample_rate(RATE);
                let better = match &best {
                    None => true,
                    // prefer f32 and fewer channels
                    Some(b) => {
                        (c.sample_format() == cpal::SampleFormat::F32 && b.sample_format() != cpal::SampleFormat::F32)
                            || (c.sample_format() == b.sample_format() && c.channels() < b.channels())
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
        pub fn start(media: Arc<MediaShared>, events: async_channel::Sender<Event>) -> Result<Self> {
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
                std::thread::Builder::new().name("hearth-audio-io".into()).spawn(move || {
                    let r = (|| -> Result<(cpal::Stream, cpal::Stream)> {
                        let host = cpal::default_host();
                        let idev = host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))?;
                        let odev = host.default_output_device().ok_or_else(|| anyhow!("no audio output found"))?;
                        let ic = pick_config(idev.supported_input_configs()?, idev.default_input_config()?);
                        let oc = pick_config(odev.supported_output_configs()?, odev.default_output_config()?);
                        let istream = match ic.sample_format() {
                            cpal::SampleFormat::I16 => build_input::<i16>(&idev, stream_config(&ic), cap_prod, enc_t)?,
                            _ => build_input::<f32>(&idev, stream_config(&ic), cap_prod, enc_t)?,
                        };
                        let ostream = match oc.sample_format() {
                            cpal::SampleFormat::I16 => build_output::<i16>(&odev, stream_config(&oc), out_cons, mix_t)?,
                            _ => build_output::<f32>(&odev, stream_config(&oc), out_cons, mix_t)?,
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
            let engine = AudioEngine { stop, threads: vec![enc, mix, io] };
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

    fn encoder_thread(media: Arc<MediaShared>, stop: Arc<AtomicBool>, mut cons: rtrb::Consumer<f32>) {
        let mut enc = match opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip) {
            Ok(e) => e,
            Err(e) => {
                tracing::error!("opus encoder: {e}");
                return;
            }
        };
        let _ = enc.set_bitrate(opus::Bitrate::Bits(40_000));
        let _ = enc.set_vbr(true);
        let _ = enc.set_inband_fec(true);
        let _ = enc.set_packet_loss_perc(10);
        let _ = enc.set_dtx(true);
        let _ = enc.set_complexity(10);
        let _ = enc.set_signal(opus::Signal::Voice);
        let mut pcm = [0f32; FRAME];
        let mut packet = [0u8; 1275];
        let mut sealed = Vec::with_capacity(1500);
        let mut level = 0f32;
        while !stop.load(Ordering::Acquire) {
            if cons.slots() < FRAME {
                std::thread::park_timeout(Duration::from_millis(20));
                continue;
            }
            let Ok(chunk) = cons.read_chunk(FRAME) else { continue };
            let (a, b) = chunk.as_slices();
            pcm[..a.len()].copy_from_slice(a);
            pcm[a.len()..].copy_from_slice(b);
            chunk.commit_all();
            let muted = media.muted.load(Ordering::Relaxed);
            level = level * 0.6 + rms(&pcm) * 0.4;
            media.mic_level.store(if muted { 0f32 } else { level }.to_bits(), Ordering::Relaxed);
            if muted || !media.active.load(Ordering::Acquire) {
                continue;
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

    /// Adaptive-enough jitter buffer with Opus in-band FEC and PLC.
    struct Stream {
        dec: opus::Decoder,
        buf: BTreeMap<u64, Vec<u8>>,
        next: Option<u64>,
        playing: bool,
        last_rx: Instant,
        level: f32,
    }

    const PREBUFFER: usize = 2; // 40 ms
    const MAX_BUFFERED: usize = 8; // 160 ms -> trim latency

    impl Stream {
        fn new() -> Option<Self> {
            Some(Self {
                dec: opus::Decoder::new(RATE, opus::Channels::Mono).ok()?,
                buf: BTreeMap::new(),
                next: None,
                playing: false,
                last_rx: Instant::now(),
                level: 0.0,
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

        fn pull(&mut self, out: &mut [f32; FRAME]) -> bool {
            if !self.playing {
                if self.buf.len() < PREBUFFER {
                    return false;
                }
                self.playing = true;
                self.next = self.buf.keys().next().copied();
            }
            if self.buf.len() > MAX_BUFFERED {
                while self.buf.len() > PREBUFFER {
                    self.buf.pop_first();
                }
                self.next = self.buf.keys().next().copied();
            }
            let Some(n) = self.next else { return false };
            let r = if let Some(p) = self.buf.remove(&n) {
                self.dec.decode_float(&p, out, false)
            } else if self.buf.is_empty() && self.last_rx.elapsed() > Duration::from_millis(250) {
                // talker went silent (DTX) or left: stop and re-prebuffer next time
                self.playing = false;
                self.next = None;
                let _ = self.dec.reset_state();
                return false;
            } else if let Some(p) = self.buf.get(&(n + 1)) {
                self.dec.decode_float(p, out, true) // recover from FEC of the next packet
            } else {
                self.dec.decode_float(&[], out, false) // packet loss concealment
            };
            self.next = Some(n + 1);
            r.is_ok()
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
        while !stop.load(Ordering::Acquire) {
            std::mem::swap(&mut incoming, &mut *media.inbox.lock());
            for f in incoming.drain(..) {
                if let Some(s) = match streams.get_mut(&f.sender) {
                    Some(s) => Some(s),
                    None => Stream::new().map(|s| streams.entry(f.sender).or_insert(s)),
                } {
                    s.push(f.counter, f.payload);
                }
            }
            let queued = prod.buffer().capacity() - prod.slots();
            if queued < target_fill && prod.slots() >= FRAME {
                mix.fill(0.0);
                let deaf = media.deafened.load(Ordering::Relaxed);
                for s in streams.values_mut() {
                    if s.pull(&mut tmp) {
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
                    *m = if x.abs() <= 0.5 { x } else { x.signum() * (0.5 + 0.5 * ((x.abs() - 0.5) * 2.0).tanh()) };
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
            if last_levels.elapsed() > Duration::from_millis(100) {
                last_levels = Instant::now();
                let mut levels: Vec<(Option<IdentityKey>, f32)> =
                    streams.iter().map(|(k, s)| (Some(*k), (s.level * 4.0).min(1.0))).collect();
                levels.push((None, (f32::from_bits(media.mic_level.load(Ordering::Relaxed)) * 4.0).min(1.0)));
                let _ = events.try_send(Event::Levels(levels));
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }
}
