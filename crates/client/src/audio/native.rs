//! Desktop audio I/O: capture -> encoder thread (echo cancellation, neural
//! noise suppression, gain control, Opus) -> seal -> QUIC datagram, and
//! datagram -> open -> mixer thread (jitter buffer, loss recovery) -> playback.
//!
//! The mixer also hands every frame it plays to the encoder thread (a third
//! SPSC ring): that is the echo canceller's reference, the exact signal sent
//! to the speakers, with no loopback capture or OS processing involved.
//!
//! Voice messages use the same threads: the encoder thread records what it
//! captured (after echo cancellation and noise suppression), and the mixer
//! thread adds the message being played to what it plays.
//!
//! The cpal device callbacks only touch wait-free SPSC ring buffers (`rtrb`),
//! never locks or allocations. Encoding and mixing run on dedicated threads
//! woken by the callbacks; the codec work itself is `hearth_voice`, shared
//! with the browser.

use crate::api::{AudioDevice, DeviceChoice, Event, VoiceSettings};
use crate::engine::Internal;
use crate::media::MediaShared;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use hearth_proto::IdentityKey;
use hearth_voice::note::{self, NoteEncoder, Player};
use hearth_voice::pipeline::{Mixer, VoiceEncoder, desktop_complexity};
use hearth_voice::{FRAME, RATE, codec};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub struct AudioEngine {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    notes: Arc<Notes>,
    events: async_channel::Sender<Event>,
    internal: mpsc::UnboundedSender<Internal>,
}

/// The voice message being recorded or played, shared with the audio
/// threads.
#[derive(Default)]
struct Notes {
    recorder: parking_lot::Mutex<Option<NoteEncoder>>,
    player: parking_lot::Mutex<Playback>,
    /// Counts `play` and `stop_playing`: a decode finishing late leaves
    /// a newer choice alone.
    generation: AtomicU32,
}

#[derive(Default)]
enum Playback {
    #[default]
    Idle,
    Decoding,
    Playing(Player),
}

impl AudioEngine {
    /// One that hears nothing and that nobody hears, for the engine's tests.
    #[cfg(test)]
    pub fn without_devices(
        events: async_channel::Sender<Event>,
        internal: mpsc::UnboundedSender<Internal>,
    ) -> Self {
        Self {
            stop: Arc::default(),
            threads: Vec::new(),
            notes: Arc::default(),
            events,
            internal,
        }
    }

    pub fn start_recording(&self) -> Result<()> {
        *self.notes.recorder.lock() = Some(NoteEncoder::new()?);
        Ok(())
    }

    /// The recording so far, and whether it reached the longest a message
    /// may be.
    pub fn recording_ms(&self) -> Option<(u32, bool)> {
        let r = self.notes.recorder.lock();
        r.as_ref().map(|r| (r.duration_ms(), r.is_full()))
    }

    /// Stop recording; the message kept (Ogg Opus) and its length come back
    /// as `Internal::Recorded`.
    pub fn stop_recording(&self, keep: bool) {
        let r = self.notes.recorder.lock().take();
        if keep {
            let file = r.map(|r| {
                let ms = r.duration_ms();
                r.finish().map(|f| (f, ms)).map_err(|e| e.to_string())
            });
            let _ = self.internal.send(Internal::Recorded(file.transpose()));
        }
    }

    /// Decode a voice message off the engine's task, then play it over the
    /// output.
    pub fn play(&self, file: Vec<u8>) {
        let generation = self.notes.generation.fetch_add(1, Ordering::AcqRel) + 1;
        *self.notes.player.lock() = Playback::Decoding;
        let (notes, events) = (self.notes.clone(), self.events.clone());
        let r = std::thread::Builder::new()
            .name("hearth-note-decode".into())
            .spawn(move || {
                let decoded = note::decode(&file);
                let mut p = notes.player.lock();
                // another message, or stopped, meanwhile
                if notes.generation.load(Ordering::Acquire) != generation {
                    return;
                }
                *p = match decoded {
                    Ok(pcm) => Playback::Playing(Player::new(pcm)),
                    Err(e) => {
                        tracing::warn!("voice message: {e}");
                        let _ = events
                            .try_send(Event::Error("This voice message cannot be played.".into()));
                        Playback::Idle
                    }
                };
            });
        if let Err(e) = r {
            tracing::warn!("voice message: {e}");
            *self.notes.player.lock() = Playback::Idle;
        }
    }

    pub fn stop_playing(&self) {
        self.notes.generation.fetch_add(1, Ordering::AcqRel);
        *self.notes.player.lock() = Playback::Idle;
    }

    /// Where playback is and how long the message is (zero while it is
    /// decoded); `None` once it ended.
    pub fn playing(&self) -> Option<(u32, u32)> {
        match &*self.notes.player.lock() {
            Playback::Idle => None,
            Playback::Decoding => Some((0, 0)),
            Playback::Playing(p) if p.done() => None,
            Playback::Playing(p) => Some((p.position_ms(), p.duration_ms())),
        }
    }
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
    if let cpal::SupportedBufferSize::Range { min, max } = sc.buffer_size()
        && *min <= want
        && want <= *max
    {
        c.buffer_size = cpal::BufferSize::Fixed(want);
    }
    c
}

/// Tells the engine, once per [`AudioEngine`], that the call's devices must
/// be reopened: one was unplugged (the call falls back to the default), or
/// the chosen one is back.
#[derive(Clone)]
struct Reopen {
    fired: Arc<AtomicBool>,
    /// The engine's stop flag: streams torn down on purpose report errors too.
    stop: Arc<AtomicBool>,
    internal: mpsc::UnboundedSender<Internal>,
}

impl Reopen {
    fn fire(&self, why: &str) {
        if !self.stop.load(Ordering::Acquire) && !self.fired.swap(true, Ordering::AcqRel) {
            tracing::info!("audio: {why}, reopening the devices");
            let _ = self.internal.send(Internal::AudioDevicesChanged);
        }
    }

    /// A stream error callback: a device that went away reopens the call.
    fn on_error(&self, what: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
        let this = self.clone();
        move |e| {
            tracing::warn!("{what} stream error: {e}");
            if matches!(
                e.kind(),
                cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
            ) {
                this.fire(&format!("{what} device lost"));
            }
        }
    }
}

fn build_input<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    mut prod: rtrb::Producer<f32>,
    wake: std::thread::Thread,
    reopen: &Reopen,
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
        reopen.on_error("input"),
        None,
    )?;
    Ok(s)
}

fn build_output<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    mut cons: rtrb::Consumer<f32>,
    wake: std::thread::Thread,
    reopen: &Reopen,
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
        reopen.on_error("output"),
        None,
    )?;
    Ok(s)
}

/// The first watched device whose presence changed, and whether it is back.
fn plug_change(watched: &[(AudioDevice, bool, bool)]) -> Option<(AudioDevice, bool)> {
    let host = cpal::default_host();
    let (inputs, outputs) = (device_list(&host, true), device_list(&host, false));
    watched.iter().find_map(|(want, input, present)| {
        let list = if *input { &inputs } else { &outputs };
        let now = list
            .iter()
            .any(|(e, _)| e.id == want.id || e.name == want.name);
        (now != *present).then(|| (want.clone(), now))
    })
}

/// How often a call that uses a chosen device checks that it is still
/// there, or, running on the default because it is missing, looks for it.
const PLUG_CHECK: Duration = Duration::from_secs(2);

/// Ids that stand for "whatever the system default is" rather than a device:
/// PipeWire's synthetic default nodes and ALSA's `default` PCM. The UI offers
/// the system default as its own entry.
fn is_default_alias(id: &cpal::DeviceId) -> bool {
    matches!(
        id.id(),
        "default" | "sysdefault" | "input_default" | "output_default" | "sink_default"
    )
}

/// Whether `d` belongs in the microphone (`input`) or speaker list.
fn listable(d: &cpal::Device, id: &cpal::DeviceId, input: bool) -> bool {
    if is_default_alias(id) {
        return false;
    }
    #[cfg(target_os = "linux")]
    if id.host() == cpal::HostId::PipeWire {
        // PipeWire lists every node: hardware and virtual devices (created
        // by a factory) but also other applications' streams (no factory),
        // and lets a sink's monitor be recorded. Keep sources as inputs and
        // sinks as outputs.
        let Ok(desc) = d.description() else {
            return false;
        };
        return desc.driver().is_some()
            && match desc.direction() {
                cpal::DeviceDirection::Input => input,
                cpal::DeviceDirection::Output | cpal::DeviceDirection::Duplex => !input,
                _ => false,
            };
    }
    if input {
        d.supports_input()
    } else {
        d.supports_output()
    }
}

fn device_list(host: &cpal::Host, input: bool) -> Vec<(AudioDevice, cpal::Device)> {
    let Ok(devices) = host.devices() else {
        return Vec::new();
    };
    let mut out: Vec<(AudioDevice, cpal::Device)> = Vec::new();
    for d in devices {
        let Ok(id) = d.id() else { continue };
        if !listable(&d, &id, input) {
            continue;
        }
        let name = d
            .description()
            .map(|n| n.name().to_string())
            .unwrap_or_else(|_| id.id().to_string());
        let entry = AudioDevice {
            id: id.to_string(),
            name,
        };
        if !out.iter().any(|(e, _)| e.id == entry.id) {
            out.push((entry, d));
        }
    }
    out
}

/// Enumerate the sound devices on a short-lived thread (a backend can take
/// a few hundred milliseconds) and answer with [`Event::AudioDevices`].
pub fn list_devices(events: async_channel::Sender<Event>) {
    let r = std::thread::Builder::new()
        .name("hearth-audio-list".into())
        .spawn(move || {
            let host = cpal::default_host();
            let names = |input| {
                device_list(&host, input)
                    .into_iter()
                    .map(|(e, _)| e)
                    .collect::<Vec<_>>()
            };
            let (inputs, outputs) = (names(true), names(false));
            tracing::debug!(
                "audio: {} host, {} inputs, {} outputs",
                host.id().name(),
                inputs.len(),
                outputs.len()
            );
            let _ = events.try_send(Event::AudioDevices { inputs, outputs });
        });
    if let Err(e) = r {
        tracing::warn!("audio: cannot list devices: {e}");
    }
}

/// The chosen device if it is still there (by id, then by name: ALSA card
/// numbers move when USB devices are plugged in a different order), else the
/// system default. The second value is the choice that could not be honoured.
fn open_device(
    host: &cpal::Host,
    want: Option<&AudioDevice>,
    input: bool,
) -> Result<(cpal::Device, Option<String>)> {
    let default = || {
        if input {
            host.default_input_device()
                .ok_or_else(|| anyhow!("no microphone found"))
        } else {
            host.default_output_device()
                .ok_or_else(|| anyhow!("no audio output found"))
        }
    };
    let Some(want) = want else {
        return Ok((default()?, None));
    };
    if let Ok(id) = want.id.parse::<cpal::DeviceId>()
        && let Some(d) = host.device_by_id(&id)
    {
        return Ok((d, None));
    }
    if let Some((_, d)) = device_list(host, input)
        .into_iter()
        .find(|(e, _)| e.name == want.name)
    {
        return Ok((d, None));
    }
    Ok((default()?, Some(want.name.clone())))
}

impl AudioEngine {
    /// The sound devices are opened once per call: a new choice restarts
    /// the engine.
    pub const VOICE_MESSAGES: bool = true;
    pub const RESTART_ON_DEVICE_CHANGE: bool = true;

    pub fn start(
        media: Arc<MediaShared>,
        events: async_channel::Sender<Event>,
        internal: mpsc::UnboundedSender<Internal>,
        devices: &DeviceChoice,
        mic: bool,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let reopen = Reopen {
            fired: Arc::new(AtomicBool::new(false)),
            stop: stop.clone(),
            internal: internal.clone(),
        };
        let (cap_prod, cap_cons) = rtrb::RingBuffer::<f32>::new(RATE as usize / 5);
        let (out_prod, out_cons) = rtrb::RingBuffer::<f32>::new(RATE as usize / 5);
        // echo reference: what the mixer plays, for the encoder thread
        let (far_prod, far_cons) = rtrb::RingBuffer::<f32>::new(RATE as usize / 2);
        let queued_ms = Arc::new(AtomicU32::new(0));
        let notes = Arc::new(Notes::default());

        let enc = {
            let (media, stop, queued_ms) = (media.clone(), stop.clone(), queued_ms.clone());
            let notes = notes.clone();
            std::thread::Builder::new()
                .name("hearth-audio-enc".into())
                .spawn(move || encoder_thread(media, notes, stop, cap_cons, far_cons, queued_ms))?
        };
        let mix = {
            let (media, stop, events) = (media.clone(), stop.clone(), events.clone());
            let notes = notes.clone();
            std::thread::Builder::new()
                .name("hearth-audio-mix".into())
                .spawn(move || {
                    mixer_thread(media, notes, stop, out_prod, far_prod, queued_ms, events)
                })?
        };
        *media.mixer_thread.lock() = Some(mix.thread().clone());

        // cpal streams are !Send on some platforms: own them on a dedicated thread.
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let io = {
            let (stop, events) = (stop.clone(), events.clone());
            let (enc_t, mix_t) = (enc.thread().clone(), mix.thread().clone());
            let devices = devices.clone();
            let reopen = reopen.clone();
            std::thread::Builder::new()
                .name("hearth-audio-io".into())
                .spawn(move || {
                    // chosen devices (device, input, present now), watched for
                    // unplugging and plugging back in
                    let mut watched: Vec<(AudioDevice, bool, bool)> = Vec::new();
                    let r = (|| -> Result<(Option<cpal::Stream>, cpal::Stream)> {
                        let host = cpal::default_host();
                        let input = if mic {
                            Some(open_device(&host, devices.input.as_ref(), true)?)
                        } else {
                            None
                        };
                        let (odev, omissing) = open_device(&host, devices.output.as_ref(), false)?;
                        let imissing = input.as_ref().and_then(|i| i.1.clone());
                        let mut chosen = vec![("Audio output", &devices.output, omissing, false)];
                        if input.is_some() {
                            chosen.push(("Microphone", &devices.input, imissing, true));
                        }
                        for (what, want, gone, input) in chosen {
                            if let Some(name) = &gone {
                                tracing::warn!("audio: {name} not found, using the default device");
                                let _ = events.try_send(Event::Notice(format!(
                                    "{what} “{name}” not found: using the default device."
                                )));
                            }
                            if let Some(want) = want {
                                watched.push((want.clone(), input, gone.is_none()));
                            }
                        }
                        let label = |d: &cpal::Device| {
                            d.description()
                                .map(|n| n.name().to_string())
                                .unwrap_or_default()
                        };
                        tracing::info!(
                            "audio: {} host, input {}, output {}",
                            host.id().name(),
                            input.as_ref().map_or("none".into(), |i| label(&i.0)),
                            label(&odev)
                        );
                        let istream = match input {
                            Some((idev, _)) => {
                                let ic = pick_config(
                                    idev.supported_input_configs()?,
                                    idev.default_input_config()?,
                                );
                                let s = match ic.sample_format() {
                                    cpal::SampleFormat::I16 => build_input::<i16>(
                                        &idev,
                                        stream_config(&ic),
                                        cap_prod,
                                        enc_t,
                                        &reopen,
                                    )?,
                                    _ => build_input::<f32>(
                                        &idev,
                                        stream_config(&ic),
                                        cap_prod,
                                        enc_t,
                                        &reopen,
                                    )?,
                                };
                                s.play()?;
                                Some(s)
                            }
                            None => None,
                        };
                        let oc = pick_config(
                            odev.supported_output_configs()?,
                            odev.default_output_config()?,
                        );
                        let ostream = match oc.sample_format() {
                            cpal::SampleFormat::I16 => build_output::<i16>(
                                &odev,
                                stream_config(&oc),
                                out_cons,
                                mix_t,
                                &reopen,
                            )?,
                            _ => build_output::<f32>(
                                &odev,
                                stream_config(&oc),
                                out_cons,
                                mix_t,
                                &reopen,
                            )?,
                        };
                        ostream.play()?;
                        Ok((istream, ostream))
                    })();
                    match r {
                        Ok(streams) => {
                            let _ = ready_tx.send(Ok(()));
                            let mut next_check = Instant::now() + PLUG_CHECK;
                            while !stop.load(Ordering::Acquire) {
                                std::thread::park_timeout(Duration::from_millis(250));
                                // Not every backend reports an unplugged device
                                // as a stream error, and none reports one that
                                // comes back: look for the chosen devices.
                                if !watched.is_empty() && Instant::now() >= next_check {
                                    next_check = Instant::now() + PLUG_CHECK;
                                    if let Some((d, back)) = plug_change(&watched) {
                                        if back {
                                            let _ = events.try_send(Event::Notice(format!(
                                                "“{}” is back: the call uses it again.",
                                                d.name
                                            )));
                                        }
                                        let why = if back { "is back" } else { "was unplugged" };
                                        reopen.fire(&format!("{} {why}", d.name));
                                        watched.clear();
                                    }
                                }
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
            notes,
            events,
            internal,
        };
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(engine),
            Ok(Err(e)) => Err(anyhow!(e)),
            Err(_) => Err(anyhow!("audio device initialisation timed out")),
        }
    }
}

/// Read exactly `out.len()` samples from a ring that holds at least that many.
fn read_into(cons: &mut rtrb::Consumer<f32>, out: &mut [f32]) {
    if let Ok(chunk) = cons.read_chunk(out.len()) {
        let (a, b) = chunk.as_slices();
        out[..a.len()].copy_from_slice(a);
        out[a.len()..].copy_from_slice(b);
        chunk.commit_all();
    }
}

/// The user's microphone processing settings, as last stored by the engine.
fn dsp_settings(media: &MediaShared) -> hearth_dsp::Settings {
    let v = VoiceSettings::from_bits(media.voice.load(Ordering::Relaxed));
    hearth_dsp::Settings {
        echo_cancellation: v.echo_cancellation,
        noise_suppression: v.noise_suppression,
        auto_gain: v.auto_gain,
    }
}

fn log_settings(s: hearth_dsp::Settings) {
    tracing::info!(
        "audio: echo cancellation {}, noise suppression {}, gain control {}",
        on_off(s.echo_cancellation),
        on_off(s.noise_suppression),
        on_off(s.auto_gain),
    );
}

fn encoder_thread(
    media: Arc<MediaShared>,
    notes: Arc<Notes>,
    stop: Arc<AtomicBool>,
    mut cons: rtrb::Consumer<f32>,
    mut far: rtrb::Consumer<f32>,
    queued_ms: Arc<AtomicU32>,
) {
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
    let settings = dsp_settings(&media);
    let mut dsp = hearth_dsp::CaptureProcessor::new(settings);
    log_settings(settings);
    const SUB: usize = hearth_dsp::FRAME;
    const _: () = assert!(FRAME.is_multiple_of(SUB));
    let mut far_frame = [0f32; SUB];
    let mut last_stats = Instant::now();
    let mut pcm = [0f32; FRAME];
    let mut sealed = Vec::with_capacity(1500);
    while !stop.load(Ordering::Acquire) {
        if cons.slots() < FRAME {
            std::thread::park_timeout(Duration::from_millis(20));
            continue;
        }
        read_into(&mut cons, &mut pcm);
        let muted = media.muted.load(Ordering::Relaxed);
        let send = !muted && media.active.load(Ordering::Acquire);
        let process = send || notes.recorder.lock().is_some();
        let settings = dsp_settings(&media);
        if settings != dsp.settings() {
            dsp.set_settings(settings);
            log_settings(settings);
        }
        // the reference first (everything played so far), then the microphone,
        // 10 ms at a time
        while far.slots() >= SUB {
            read_into(&mut far, &mut far_frame);
            dsp.render(&far_frame);
        }
        // reference -> speaker: the playout queue, plus device and capture
        // buffering; AEC3 refines this itself
        dsp.set_delay_ms(queued_ms.load(Ordering::Relaxed) as i32 + 30);
        for sub in pcm.as_chunks_mut::<SUB>().0 {
            if let Err(e) = dsp.capture(sub, process) {
                tracing::warn!("voice processing: {e:#}");
            }
        }
        if let Some(r) = notes.recorder.lock().as_mut()
            && let Err(e) = r.push(&pcm)
        {
            tracing::warn!("voice message: {e}");
        }
        if last_stats.elapsed() > Duration::from_secs(5) && send {
            last_stats = Instant::now();
            let s = dsp.stats();
            tracing::debug!(
                "voice processing: echo removed {} dB (delay {} ms), speech/noise {} dB",
                s.erle_db.map_or("-".into(), |v| format!("{v:.0}")),
                s.echo_delay_ms.map_or("-".into(), |v| v.to_string()),
                s.snr_db.map_or("-".into(), |v| format!("{v:.0}")),
            );
        }
        let tuning = media.tuning();
        enc.set_bitrate(tuning.bitrate);
        enc.set_packet_frames(tuning.frames as usize);
        match enc.process(&pcm, send, tuning.loss_pct) {
            Ok(Some((packet, frames))) => {
                media.send_frame(packet, frames as u32, &mut sealed);
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("opus encode: {e}"),
        }
        let level = if muted { 0.0 } else { enc.level() };
        media.mic_level.store(level.to_bits(), Ordering::Relaxed);
    }
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn mixer_thread(
    media: Arc<MediaShared>,
    notes: Arc<Notes>,
    stop: Arc<AtomicBool>,
    mut prod: rtrb::Producer<f32>,
    mut far: rtrb::Producer<f32>,
    queued_ms: Arc<AtomicU32>,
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
        if let Some(gains) = media.gains.lock().take() {
            mixer.gains = gains;
        }
        std::mem::swap(&mut incoming, &mut *media.inbox.lock());
        for f in incoming.drain(..) {
            mixer.push(f.sender, f.counter, f.payload);
        }
        let queued = prod.buffer().capacity() - prod.slots();
        if queued < target_fill && prod.slots() >= FRAME {
            mixer.mix(&mut mix, media.deafened.load(Ordering::Relaxed));
            if let Playback::Playing(p) = &mut *notes.player.lock() {
                p.mix_into(&mut mix);
            }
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
            // the echo canceller's reference (dropped if the encoder stalls)
            if let Ok(mut chunk) = far.write_chunk_uninit(FRAME) {
                let (a, b) = chunk.as_mut_slices();
                for (dst, src) in a.iter_mut().chain(b.iter_mut()).zip(mix.iter()) {
                    dst.write(*src);
                }
                // SAFETY: every slot of the chunk was written just above.
                unsafe { chunk.commit_all() };
            }
            queued_ms.store((queued * 1000 / RATE as usize) as u32, Ordering::Relaxed);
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
