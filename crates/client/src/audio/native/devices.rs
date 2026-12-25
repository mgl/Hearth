//! The sound devices of a call: found, opened, and watched for unplugging.

use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::sync::mpsc::Sender;
use std::thread::Thread;

/// How often a call that uses a chosen device checks that it is still
/// there, or, running on the default because it is missing, looks for it.
const PLUG_CHECK: Duration = Duration::from_secs(2);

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
pub(super) struct Reopen {
    fired: Arc<AtomicBool>,
    /// The engine's stop flag: streams torn down on purpose report errors too.
    stop: Arc<AtomicBool>,
    internal: mpsc::UnboundedSender<Internal>,
}

impl Reopen {
    pub(super) fn new(stop: Arc<AtomicBool>, internal: mpsc::UnboundedSender<Internal>) -> Self {
        Self {
            fired: Arc::default(),
            stop,
            internal,
        }
    }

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

/// What [`run`] opens, and what the streams feed or drain.
pub(super) struct Wanted {
    pub devices: DeviceChoice,
    /// Whether the microphone is opened too.
    pub mic: bool,
    pub samples_in: rtrb::Producer<f32>,
    pub samples_out: rtrb::Consumer<f32>,
    /// Woken by the microphone and by the output.
    pub encoder: Thread,
    pub mixer: Thread,
    pub reopen: Reopen,
    pub events: async_channel::Sender<Event>,
}

/// A device the user chose, watched for unplugging and plugging back in.
struct Watched {
    device: AudioDevice,
    input: bool,
    /// Whether it was there when the call opened its devices.
    present: bool,
}

/// The streams, playing for as long as they are kept.
struct Streams {
    _input: Option<cpal::Stream>,
    _output: cpal::Stream,
}

/// Opens the devices, tells `ready` how that went, and holds them until the
/// engine stops. A thread of its own runs this: cpal streams are !Send on
/// some platforms.
pub(super) fn run(wanted: Wanted, ready: Sender<Result<()>>) {
    let (events, reopen) = (wanted.events.clone(), wanted.reopen.clone());
    match open(wanted) {
        Ok((_streams, watched)) => {
            let _ = ready.send(Ok(()));
            watch(watched, &events, &reopen);
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
}

fn open(w: Wanted) -> Result<(Streams, Vec<Watched>)> {
    let host = cpal::default_host();
    let input = match w.mic {
        true => Some(open_device(&host, w.devices.input.as_ref(), true)?),
        false => None,
    };
    let (output, missing) = open_device(&host, w.devices.output.as_ref(), false)?;
    let mut chosen = vec![("Audio output", w.devices.output, missing, false)];
    if let Some((_, missing)) = &input {
        chosen.push(("Microphone", w.devices.input, missing.clone(), true));
    }
    let mut watched = Vec::new();
    for (what, device, missing, input) in chosen {
        if let Some(name) = &missing {
            tracing::warn!("audio: {name} not found, using the default device");
            let _ = w.events.try_send(Event::Notice(format!(
                "{what} “{name}” not found: using the default device."
            )));
        }
        if let Some(device) = device {
            watched.push(Watched {
                device,
                input,
                present: missing.is_none(),
            });
        }
    }
    let input = input.map(|(device, _)| device);
    tracing::info!(
        "audio: {} host, input {}, output {}",
        host.id().name(),
        input.as_ref().map_or("none".into(), label),
        label(&output)
    );
    let input = match input {
        Some(d) => Some(capture(&d, w.samples_in, w.encoder, &w.reopen)?),
        None => None,
    };
    let streams = Streams {
        _input: input,
        _output: play(&output, w.samples_out, w.mixer, &w.reopen)?,
    };
    Ok((streams, watched))
}

fn label(d: &cpal::Device) -> String {
    d.description()
        .map(|n| n.name().to_string())
        .unwrap_or_default()
}

fn capture(
    device: &cpal::Device,
    samples: rtrb::Producer<f32>,
    wake: Thread,
    reopen: &Reopen,
) -> Result<cpal::Stream> {
    let default = device.default_input_config()?;
    let c = pick_config(device.supported_input_configs()?, default);
    let cfg = stream_config(&c);
    let stream = match c.sample_format() {
        SampleFormat::I16 => build_input::<i16>(device, cfg, samples, wake, reopen)?,
        _ => build_input::<f32>(device, cfg, samples, wake, reopen)?,
    };
    stream.play()?;
    Ok(stream)
}

fn play(
    device: &cpal::Device,
    samples: rtrb::Consumer<f32>,
    wake: Thread,
    reopen: &Reopen,
) -> Result<cpal::Stream> {
    let default = device.default_output_config()?;
    let c = pick_config(device.supported_output_configs()?, default);
    let cfg = stream_config(&c);
    let stream = match c.sample_format() {
        SampleFormat::I16 => build_output::<i16>(device, cfg, samples, wake, reopen)?,
        _ => build_output::<f32>(device, cfg, samples, wake, reopen)?,
    };
    stream.play()?;
    Ok(stream)
}

/// Waits for the engine to stop. Not every backend reports an unplugged
/// device as a stream error, and none reports one that comes back: the chosen
/// devices are looked for meanwhile, until one changed.
fn watch(mut watched: Vec<Watched>, events: &async_channel::Sender<Event>, reopen: &Reopen) {
    let mut next_check = Instant::now() + PLUG_CHECK;
    while !reopen.stop.load(Ordering::Acquire) {
        std::thread::park_timeout(Duration::from_millis(250));
        if watched.is_empty() || Instant::now() < next_check {
            continue;
        }
        next_check = Instant::now() + PLUG_CHECK;
        let Some((name, back)) = plug_change(&watched) else {
            continue;
        };
        if back {
            let _ = events.try_send(Event::Notice(format!(
                "“{name}” is back: the call uses it again."
            )));
        }
        let why = if back { "is back" } else { "was unplugged" };
        reopen.fire(&format!("{name} {why}"));
        watched.clear();
    }
}

/// The first watched device whose presence changed, and whether it is back.
fn plug_change(watched: &[Watched]) -> Option<(String, bool)> {
    let host = cpal::default_host();
    let (inputs, outputs) = (device_list(&host, true), device_list(&host, false));
    watched.iter().find_map(|w| {
        let list = if w.input { &inputs } else { &outputs };
        let now = list
            .iter()
            .any(|(e, _)| e.id == w.device.id || e.name == w.device.name);
        (now != w.present).then(|| (w.device.name.clone(), now))
    })
}
