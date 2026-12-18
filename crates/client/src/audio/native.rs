//! Desktop audio I/O: capture -> encoder thread -> seal -> QUIC datagram, and
//! datagram -> open -> mixer thread (jitter buffer, loss recovery) -> playback.
//!
//! The cpal device callbacks only touch wait-free SPSC ring buffers (`rtrb`),
//! never locks or allocations. Encoding and mixing run on dedicated threads
//! woken by the callbacks; the codec work itself is `hearth_voice`, shared
//! with the browser.

use crate::api::Event;
use crate::engine::Internal;
use crate::media::MediaShared;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use hearth_proto::IdentityKey;
use hearth_voice::pipeline::{Mixer, VoiceEncoder, desktop_complexity};
use hearth_voice::{FRAME, RATE, codec};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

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
    pub fn start(
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        _internal: mpsc::UnboundedSender<Internal>,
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
                            _ => build_input::<f32>(&idev, stream_config(&ic), cap_prod, enc_t)?,
                        };
                        let ostream = match oc.sample_format() {
                            cpal::SampleFormat::I16 => {
                                build_output::<i16>(&odev, stream_config(&oc), out_cons, mix_t)?
                            }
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

fn encoder_thread(media: Arc<MediaShared>, stop: Arc<AtomicBool>, mut cons: rtrb::Consumer<f32>) {
    let mut enc = match VoiceEncoder::new() {
        Ok((e, refused)) => {
            for (req, e) in refused {
                tracing::warn!("opus encoder ctl {req}: {e}");
            }
            e
        }
        Err(e) => {
            tracing::error!("opus encoder: {e}");
            return;
        }
    };
    tracing::info!("audio: {} (DRED, OSCE)", codec::version());
    let mut pcm = [0f32; FRAME];
    let mut sealed = Vec::with_capacity(1500);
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
        let send = !muted && media.active.load(Ordering::Acquire);
        let rx_loss = media.rx_loss_pct.load(Ordering::Relaxed);
        match enc.process(&pcm, send, rx_loss) {
            Ok(Some(packet)) => {
                media.send_frame(packet, &mut sealed);
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("opus encode: {e}"),
        }
        let level = if muted { 0.0 } else { enc.level() };
        media.mic_level.store(level.to_bits(), Ordering::Relaxed);
    }
}

fn mixer_thread(
    media: Arc<MediaShared>,
    stop: Arc<AtomicBool>,
    mut prod: rtrb::Producer<f32>,
    events: async_channel::Sender<Event>,
) {
    let mut mixer = match Mixer::<IdentityKey>::new(desktop_complexity) {
        Ok(m) => m,
        Err(e) => {
            tracing::error!("opus DRED decoder: {e}");
            return;
        }
    };
    let mut mix = [0f32; FRAME];
    let mut last_levels = Instant::now();
    let mut last_loss_report = Instant::now();
    let target_fill = FRAME * 2; // 40 ms queued at the device
    let mut incoming = Vec::new();
    while !stop.load(Ordering::Acquire) {
        std::mem::swap(&mut incoming, &mut *media.inbox.lock());
        for f in incoming.drain(..) {
            mixer.push(f.sender, f.counter, f.payload);
        }
        let queued = prod.buffer().capacity() - prod.slots();
        if queued < target_fill && prod.slots() >= FRAME {
            mixer.mix(&mut mix, media.deafened.load(Ordering::Relaxed));
            let r = mixer.recovered;
            media.set_recovered(r.fec, r.dred, r.concealed);
            if let Ok(mut chunk) = prod.write_chunk_uninit(FRAME) {
                let (a, b) = chunk.as_mut_slices();
                for (dst, src) in a.iter_mut().chain(b.iter_mut()).zip(mix.iter()) {
                    dst.write(*src);
                }
                // SAFETY: every slot of the chunk was written just above.
                unsafe { chunk.commit_all() };
            }
            continue;
        }
        if last_loss_report.elapsed() > Duration::from_millis(500) {
            last_loss_report = Instant::now();
            media.rx_loss_pct.store(mixer.loss_pct(), Ordering::Relaxed);
        }
        if last_levels.elapsed() > Duration::from_millis(100) {
            last_levels = Instant::now();
            let mic = f32::from_bits(media.mic_level.load(Ordering::Relaxed));
            let _ = events.try_send(Event::Levels(crate::audio::levels(mixer.levels(), mic)));
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }
}
