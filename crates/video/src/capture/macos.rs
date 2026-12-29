//! Screens with ScreenCaptureKit.

mod sound;

pub use super::camera::cameras;
use super::{Format, Screen, Slot, camera as cam};
use crate::picture::{Order, Pixels};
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
    let named = all.iter().enumerate().filter_map(|(i, m)| {
        Some(Screen {
            id: id(m)?,
            name: match (m.friendly_name(), all.len()) {
                (_, 1) => "Entire screen".into(),
                (Ok(name), _) => format!("Screen {}: {name}", i + 1),
                (Err(_), _) => format!("Screen {}", i + 1),
            },
            window: false,
        })
    });
    Ok(named.collect())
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
        format!("{e} (allow Hearth in System Settings, Privacy & Security, Screen Recording)")
    })?;
    thread::Builder::new()
        .name("hearth-screen".into())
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
