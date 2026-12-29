//! Media Foundation: a reader gives the pictures of a camera one by one, as
//! the camera makes them.

#![expect(unsafe_code, reason = "calls Media Foundation")]

use super::super::{Device, Format, Layout, Raw, Slot};
use super::{Mode, ranked};
use crate::foundation::{Started, taken, text, two, why};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::GUID;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Longest time without a picture.
const PATIENCE: Duration = Duration::from_secs(5);
/// More modes than any camera has.
const MODES: u32 = 1000;

/// What we read, the least work first.
const LAYOUTS: [(GUID, Layout); 4] = [
    (MFVideoFormat_NV12, Layout::Nv12),
    (MFVideoFormat_I420, Layout::I420),
    (MFVideoFormat_YUY2, Layout::Yuyv),
    (MFVideoFormat_MJPG, Layout::Jpeg),
];

/// Stops its thread, which closes the camera.
pub struct Capture(Arc<AtomicBool>);

impl Drop for Capture {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Media Foundation must have been started.
fn devices() -> Result<Vec<IMFActivate>, String> {
    let mut wanted = None;
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    // SAFETY: the calls give the attributes, then the list and its length.
    unsafe {
        MFCreateAttributes(&mut wanted, 1).map_err(why("attributes"))?;
        let wanted = wanted.ok_or("no attributes")?;
        let (key, cameras) = (
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        );
        wanted.SetGUID(key, cameras).map_err(why("attributes"))?;
        MFEnumDeviceSources(&wanted, &mut list, &mut count)
            .map_err(why("Could not list the cameras"))?;
        Ok(taken(list, count))
    }
}

/// The same for a camera each time it is plugged in the same place.
fn id(device: &IMFActivate) -> Option<String> {
    let key = &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK;
    text(device, key)
}

pub fn cameras() -> Result<Vec<Device>, String> {
    let _started = Started::new()?;
    let named = |d: &IMFActivate| {
        Some(Device {
            id: id(d)?,
            name: text(d, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
        })
    };
    Ok(devices()?.iter().filter_map(named).collect())
}

pub fn camera(wanted: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Capture, String> {
    let wanted = wanted.map(str::to_owned);
    let stop = Arc::new(AtomicBool::new(false));
    let capture = Capture(stop.clone());
    let (ready, ready_rx) = mpsc::channel();
    // the camera stays on the thread that opened it
    thread::Builder::new()
        .name("hearth-camera".into())
        .spawn(move || {
            let opened = Started::new().and_then(|started| {
                let mut camera = Camera::open(wanted.as_deref(), format)?;
                // one that another program holds says so now
                camera.read(&to)?;
                Ok((started, camera))
            });
            // in this order: what is last is released first
            let (_started, mut camera) = match opened {
                Ok(o) => o,
                Err(e) => return drop(ready.send(Err(e))),
            };
            let _ = ready.send(Ok(()));
            let mut last = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                match camera.read(&to) {
                    Ok(true) => last = Instant::now(),
                    Ok(false) if last.elapsed() < PATIENCE => {}
                    other => {
                        tracing::warn!("camera: stopped: {other:?}");
                        to.end("The camera stopped.");
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    ready_rx.recv().map_err(|e| e.to_string())??;
    Ok(capture)
}

/// How the pictures come.
#[derive(Debug, Clone, Copy)]
struct Shape {
    layout: Layout,
    mode: Mode,
    stride: usize,
}

impl Shape {
    /// `None` for those we do not read.
    fn of(t: &IMFMediaType) -> Option<Self> {
        // SAFETY: plain getters.
        let (kind, size, rate, stride) = unsafe {
            (
                t.GetGUID(&MF_MT_SUBTYPE).ok()?,
                t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?,
                t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(two(0, 1)),
                t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(0),
            )
        };
        let half = |n: u64| ((n >> 32) as u32, n as u32);
        let cost = LAYOUTS.iter().position(|(k, _)| *k == kind)?;
        let layout = LAYOUTS[cost].1;
        let ((width, height), (pictures, seconds)) = (half(size), half(rate));
        let least = width as usize * if layout == Layout::Yuyv { 2 } else { 1 };
        Some(Self {
            layout,
            mode: Mode {
                width,
                height,
                fps: f64::from(pictures) / f64::from(seconds.max(1)),
                cost: cost as u8,
            },
            // signed: these layouts are never upside down
            stride: usize::try_from(stride as i32).unwrap_or(0).max(least),
        })
    }
}

struct Camera {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    shape: Shape,
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: a plain call; the camera is released even if a driver keeps
        // something of it.
        let _ = unsafe { self.source.Shutdown() };
    }
}

impl Camera {
    /// The first one if the one wanted is not there.
    fn open(wanted: Option<&str>, f: Format) -> Result<Self, String> {
        let all = devices()?;
        let is_wanted = |d: &&IMFActivate| wanted.is_some() && id(d).as_deref() == wanted;
        let device = (all.iter().find(is_wanted))
            .or(all.first())
            .ok_or("no camera")?;
        // SAFETY: plain calls, on the thread that started Media Foundation.
        unsafe {
            let source: IMFMediaSource = device.ActivateObject().map_err(why("camera"))?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, None).map_err(|e| {
                let _ = source.Shutdown();
                why("camera")(e)
            })?;
            let mut camera = Self {
                source,
                reader,
                shape: Shape {
                    layout: Layout::Nv12,
                    mode: Mode {
                        width: 0,
                        height: 0,
                        fps: 0.,
                        cost: 0,
                    },
                    stride: 0,
                },
            };
            camera.choose(f)?;
            tracing::info!("camera: {:?}", camera.shape);
            Ok(camera)
        }
    }

    /// The best mode that the camera takes.
    fn choose(&mut self, f: Format) -> Result<(), String> {
        // SAFETY: plain calls.
        let types: Vec<(IMFMediaType, Shape)> = (0..MODES)
            .map_while(|i| unsafe { self.reader.GetNativeMediaType(VIDEO, i) }.ok())
            .filter_map(|t| Shape::of(&t).map(|s| (t, s)))
            .collect();
        let modes: Vec<Mode> = types.iter().map(|(_, s)| s.mode).collect();
        let mut last = "The camera gives no picture that Hearth reads.".into();
        for i in ranked(&modes, f) {
            let (kind, shape) = &types[i];
            // SAFETY: a type that the reader gave.
            match unsafe { self.reader.SetCurrentMediaType(VIDEO, None, kind) } {
                Ok(()) => {
                    self.shape = *shape;
                    return Ok(());
                }
                Err(e) => last = why("camera")(e),
            }
        }
        Err(last)
    }

    /// Waits for the next picture; false if none came, or one that cannot be
    /// read.
    fn read(&mut self, to: &Slot) -> Result<bool, String> {
        let (mut flags, mut sample) = (0, None);
        // SAFETY: what is given back is ours, and the address of the bytes is
        // valid until the buffer is unlocked.
        unsafe {
            self.reader
                .ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
                .map_err(why("camera"))?;
            let says = |f: MF_SOURCE_READER_FLAG| flags & f.0 as u32 != 0;
            if says(MF_SOURCE_READERF_ERROR) || says(MF_SOURCE_READERF_ENDOFSTREAM) {
                return Err("camera: the end".into());
            }
            if says(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) {
                let now = (self.reader.GetCurrentMediaType(VIDEO)).map_err(why("camera"))?;
                self.shape = Shape::of(&now).ok_or("camera: another kind of picture")?;
            }
            let Some(sample) = sample else {
                return Ok(false);
            };
            let buffer = sample.ConvertToContiguousBuffer().map_err(why("camera"))?;
            let (mut at, mut len) = (std::ptr::null_mut(), 0);
            (buffer.Lock(&mut at, None, Some(&mut len))).map_err(why("camera"))?;
            let read = !at.is_null()
                && to.put_raw(Raw {
                    layout: self.shape.layout,
                    data: std::slice::from_raw_parts(at, len as usize),
                    width: self.shape.mode.width,
                    height: self.shape.mode.height,
                    stride: self.shape.stride,
                });
            let _ = buffer.Unlock();
            Ok(read)
        }
    }
}
