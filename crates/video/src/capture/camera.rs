//! Cameras on Windows and macOS.

use super::{Device, Format, Layout, Raw, Slot};
use nokhwa::Camera;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
    Resolution,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

/// Stops its thread, which closes the camera.
pub struct Capture(Arc<AtomicBool>);

impl Drop for Capture {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// macOS asks the user, the first time.
fn allowed() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if !nokhwa::nokhwa_check() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        nokhwa::nokhwa_initialize(move |yes| {
            let _ = tx.lock().map(|tx| tx.send(yes));
        });
        if !rx.recv().unwrap_or(false) {
            return Err(
                "Hearth may not use the camera: allow it in System Settings, \
                        Privacy & Security, Camera."
                    .into(),
            );
        }
    }
    Ok(())
}

fn index(i: &CameraIndex) -> String {
    match i {
        CameraIndex::Index(n) => n.to_string(),
        CameraIndex::String(s) => s.clone(),
    }
}

pub fn cameras() -> Result<Vec<Device>, String> {
    let list =
        nokhwa::query(ApiBackend::Auto).map_err(|e| format!("Could not list the cameras: {e}"))?;
    Ok(list
        .iter()
        .map(|c| Device {
            id: index(c.index()),
            name: c.human_name(),
        })
        .collect())
}

pub fn camera(id: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Capture, String> {
    allowed()?;
    let list = nokhwa::query(ApiBackend::Auto).map_err(|e| e.to_string())?;
    let chosen = list
        .iter()
        .find(|c| id == Some(index(c.index()).as_str()))
        .or(list.first())
        .ok_or("no camera")?
        .index()
        .clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let stopped = stop.clone();
    // the camera stays on the thread that opened it
    thread::Builder::new()
        .name("hearth-camera".into())
        .spawn(move || {
            let mut camera = match open(chosen, format) {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            let mut failures = 0;
            while !stopped.load(Ordering::Relaxed) {
                let sound = match camera.frame() {
                    Ok(f) => {
                        let Resolution { width_x, height_y } = f.resolution();
                        put(&to, f.source_frame_format(), f.buffer(), width_x, height_y)
                    }
                    Err(e) => {
                        tracing::debug!("camera: {e}");
                        false
                    }
                };
                failures = if sound { 0 } else { failures + 1 };
                if failures > 30 {
                    to.end("The camera stopped.");
                    break;
                }
            }
            let _ = camera.stop_stream();
        })
        .map_err(|e| e.to_string())?;
    ready_rx.recv().map_err(|e| e.to_string())??;
    Ok(Capture(stop))
}

fn open(index: CameraIndex, f: Format) -> Result<Camera, String> {
    let wanted = CameraFormat::new(Resolution::new(f.width, f.height), FrameFormat::NV12, f.fps);
    let mut last = String::new();
    for kind in [
        RequestedFormatType::Closest(wanted),
        RequestedFormatType::HighestFrameRate(f.fps),
        RequestedFormatType::None,
    ] {
        let opened = Camera::new(index.clone(), RequestedFormat::new::<RgbFormat>(kind))
            .and_then(|mut c| c.open_stream().map(|()| c));
        match opened {
            Ok(c) => {
                tracing::info!("camera: {}", c.camera_format());
                return Ok(c);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn put(to: &Slot, format: FrameFormat, data: &[u8], width: u32, height: u32) -> bool {
    let w = width as usize;
    let (layout, row) = match format {
        FrameFormat::MJPEG => (Layout::Jpeg, 0),
        FrameFormat::YUYV => (Layout::Yuyv, w * 2),
        FrameFormat::NV12 => (Layout::Nv12, w),
        FrameFormat::RAWRGB => (Layout::Rgb, w * 3),
        FrameFormat::RAWBGR => (Layout::Bgr, w * 3),
        FrameFormat::GRAY => return false,
    };
    to.put_raw(Raw {
        layout,
        data,
        width,
        height,
        stride: row,
    })
}
