//! Screens and windows with Windows Graphics Capture.

mod sound;

pub use super::camera::cameras;
use super::{Format, Screen, Slot, camera as cam};
use crate::picture::{Order, Pixels};
pub use sound::{Sound, sound};
use std::sync::Arc;
use std::time::Duration;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    GraphicsCaptureItemType, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

type Error = Box<dyn std::error::Error + Send + Sync>;

#[allow(dead_code)] // held until dropped
pub enum Capture {
    Camera(cam::Capture),
    Screen(Control),
}

pub struct Control(Option<CaptureControl<Handler, Error>>);

impl Drop for Control {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            // waits for its thread
            let _ = std::thread::Builder::new()
                .name("hearth-screen-stop".into())
                .spawn(move || c.stop());
        }
    }
}

pub struct Handler(Arc<Slot>);

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Arc<Slot>;
    type Error = Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Error> {
        Ok(Self(ctx.flags))
    }

    fn on_frame_arrived(&mut self, f: &mut Frame, _: InternalCaptureControl) -> Result<(), Error> {
        let mut b = f.buffer()?;
        let (w, h, stride) = (b.width(), b.height(), b.row_pitch() as usize);
        if let Some(px) = Pixels::new(b.as_raw_buffer(), w, h, stride, Order::Bgra) {
            self.0.put(px);
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Error> {
        self.0.end("The window was closed.");
        Ok(())
    }
}

pub fn camera(id: Option<&str>, f: Format, to: Arc<Slot>) -> Result<Capture, String> {
    cam::camera(id, f, to).map(Capture::Camera)
}

pub fn screens() -> Result<Vec<Screen>, String> {
    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    let mut all: Vec<Screen> = monitors
        .iter()
        .enumerate()
        .map(|(i, m)| Screen {
            id: format!("m{}", m.as_raw_hmonitor() as usize),
            name: match (m.name(), monitors.len()) {
                (_, 1) => "Entire screen".into(),
                (Ok(name), _) => format!("Screen {}: {name}", i + 1),
                (Err(_), _) => format!("Screen {}", i + 1),
            },
            window: false,
        })
        .collect();
    let ours = std::process::id();
    for w in Window::enumerate().unwrap_or_default() {
        let title = w.title().unwrap_or_default();
        if title.is_empty() || w.process_id().is_ok_and(|p| p == ours) {
            continue;
        }
        all.push(Screen {
            id: format!("w{}", w.as_raw_hwnd() as usize),
            name: title,
            window: true,
        });
    }
    Ok(all)
}

pub fn screen(id: Option<&str>, f: Format, to: Arc<Slot>) -> Result<Option<Capture>, String> {
    let handle = |id: &str| id.get(1..)?.parse::<usize>().ok();
    let control = match id {
        Some(id) if id.starts_with('w') => {
            let wanted = handle(id);
            let w = Window::enumerate()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|w| Some(w.as_raw_hwnd() as usize) == wanted)
                .ok_or("That window is gone.")?;
            start(w, f, to)?
        }
        _ => {
            let wanted = id.and_then(handle);
            let chosen = Monitor::enumerate()
                .unwrap_or_default()
                .into_iter()
                .find(|m| Some(m.as_raw_hmonitor() as usize) == wanted);
            let m = match chosen {
                Some(m) => m,
                None => Monitor::primary().map_err(|e| e.to_string())?,
            };
            start(m, f, to)?
        }
    };
    Ok(Some(Capture::Screen(Control(Some(control)))))
}

fn start<T>(item: T, f: Format, to: Arc<Slot>) -> Result<CaptureControl<Handler, Error>, String>
where
    T: TryInto<GraphicsCaptureItemType> + Copy + Send + 'static,
{
    // older versions of Windows 10 refuse the last two settings
    let every = Duration::from_millis(1000 / f.fps as u64);
    let mut last = String::new();
    for (border, interval) in [
        (
            DrawBorderSettings::WithoutBorder,
            MinimumUpdateIntervalSettings::Custom(every),
        ),
        (
            DrawBorderSettings::Default,
            MinimumUpdateIntervalSettings::Default,
        ),
    ] {
        let settings = Settings::new(
            item,
            CursorCaptureSettings::WithCursor,
            border,
            SecondaryWindowSettings::Default,
            interval,
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            to.clone(),
        );
        match Handler::start_free_threaded(settings) {
            Ok(c) => return Ok(c),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}
