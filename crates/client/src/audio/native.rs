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

mod devices;

pub use devices::list_devices;

use crate::api::{AudioDevice, DeviceChoice, Event, VoiceSettings};
use crate::engine::Internal;
use crate::media::MediaShared;
use crate::text::text;
use anyhow::{Result, anyhow};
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
                            .try_send(Event::Error(text!("This voice message cannot be played.")));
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
        let reopen = devices::Reopen::new(stop.clone(), internal.clone());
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

        let (ready, opened) = std::sync::mpsc::channel();
        let io = {
            let wanted = devices::Wanted {
                devices: devices.clone(),
                mic,
                samples_in: cap_prod,
                samples_out: out_cons,
                encoder: enc.thread().clone(),
                mixer: mix.thread().clone(),
                reopen,
                events: events.clone(),
            };
            std::thread::Builder::new()
                .name("hearth-audio-io".into())
                .spawn(move || devices::run(wanted, ready))?
        };
        let engine = AudioEngine {
            stop,
            threads: vec![enc, mix, io],
            notes,
            events,
            internal,
        };
        match opened.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(engine),
            Ok(Err(e)) => Err(anyhow!("{e:#}")),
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
    let mut mixer = match Mixer::<(IdentityKey, bool)>::new(desktop_complexity) {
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
            // of a person's voice, and of the sound of their screen
            let both = |(id, g)| [((id, false), g), ((id, true), g)];
            mixer.gains = gains.into_iter().flat_map(both).collect();
        }
        std::mem::swap(&mut incoming, &mut *media.inbox.lock());
        for f in incoming.drain(..) {
            mixer.push((f.sender, f.sound), f.counter, f.payload);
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
            let voices = mixer.levels().filter(|((_, sound), _)| !sound);
            let voices = voices.map(|((id, _), level)| (id, level));
            let _ = events.try_send(Event::Levels(crate::audio::levels(voices, mic)));
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }
}
