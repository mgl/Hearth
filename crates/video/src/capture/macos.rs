//! Screens with ScreenCaptureKit.

mod sound;

pub use super::camera::cameras;
use super::{Format, Screen, Slot, camera as cam};
use crate::picture::{Order, Pixels, Small, small};
pub use sound::{Sound, sound};
use std::sync::Arc;
use std::thread;
use xcap::{FrameBufferPool, Monitor, VideoRecorder, VideoRecorderOptions};

#[allow(dead_code)] // held until dropped
pub enum Capture {
    Camera(cam::Capture),
    Screen(Recording),
}

pub struct Recording(VideoRecorder);

impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

fn monitors() -> Result<Vec<Monitor>, String> {
    Monitor::all().map_err(|e| e.to_string())
}

fn id(m: &Monitor) -> Option<String> {
    m.id().ok().map(|n| n.to_string())
}

pub fn camera(id: Option<&str>, f: Format, to: Arc<Slot>) -> Result<Capture, String> {
    cam::camera(id, f, to).map(Capture::Camera)
}

pub fn screens() -> Result<Vec<Screen>, String> {
    let all = monitors()?;
    let named = all.iter().filter_map(|m| {
        Some(Screen {
            id: id(m)?,
            name: m.friendly_name().unwrap_or_default(),
            window: false,
            about: match (m.width(), m.height()) {
                (Ok(w), Ok(h)) => format!("{w} × {h}"),
                _ => String::new(),
            },
            minimized: false,
        })
    });
    Ok(named.collect())
}

pub fn preview(wanted: &str, max: (u32, u32)) -> Option<Small> {
    let all = monitors().ok()?;
    let m = all.iter().find(|m| id(m).as_deref() == Some(wanted))?;
    let image = m.capture_image().ok()?;
    let (w, h) = image.dimensions();
    let px = Pixels::new(image.as_raw(), w, h, w as usize * 4, Order::Rgba)?;
    Some(small(px, max))
}

pub fn screen(wanted: Option<&str>, f: Format, to: Arc<Slot>) -> Result<Option<Capture>, String> {
    let all = monitors()?;
    let main = |m: &&Monitor| m.is_primary().unwrap_or(false);
    let m = all
        .iter()
        .find(|m| wanted.is_some() && id(m).as_deref() == wanted)
        .or(all.iter().find(main))
        .or(all.first())
        .ok_or("no screen")?;
    let pool = FrameBufferPool::new(2);
    let mut options = VideoRecorderOptions::default()
        .fps(f.fps)
        .buffer_pool(pool.clone());
    options.excludes_own_windows = false;
    let (recorder, frames) = m
        .video_recorder_with_options(options)
        .map_err(|e| e.to_string())?;
    recorder.start().map_err(|e| {
        format!("{e} (allow Clos in System Settings, Privacy & Security, Screen Recording)")
    })?;
    thread::Builder::new()
        .name("clos-screen".into())
        .spawn(move || {
            while let Ok(f) = frames.recv() {
                let stride = f.width as usize * 4;
                if let Some(px) = Pixels::new(&f.raw, f.width, f.height, stride, Order::Rgba) {
                    to.put(px);
                }
                pool.recycle(f.raw);
            }
            to.end("The system stopped sharing the screen.");
        })
        .map_err(|e| e.to_string())?;
    Ok(Some(Capture::Screen(Recording(recorder))))
}
