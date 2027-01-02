//! Screens and windows with Windows Graphics Capture.

mod sound;
mod state;

pub use super::camera::cameras;
use super::{Format, Screen, Slot, camera as cam};
use crate::picture::{Order, Pixels, Small, small};
pub use sound::{Sound, sound};
use std::sync::{Arc, mpsc};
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
                .name("clos-screen-stop".into())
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

/// A window smaller than this, each way, has nothing worth showing.
const SMALLEST: i32 = 48;
/// How long the first picture of a screen or a window may take.
const FIRST_PICTURE: Duration = Duration::from_millis(500);

fn monitor_id(m: &Monitor) -> String {
    format!("m{}", m.as_raw_hmonitor() as usize)
}

fn window_id(w: &Window) -> String {
    format!("w{}", w.as_raw_hwnd() as usize)
}

/// The windows one may want to show, the one in front first: not ours, and
/// not those the system keeps for itself.
fn windows() -> Vec<(Window, String, bool)> {
    let ours = std::process::id();
    let all = Window::enumerate().unwrap_or_default();
    let listed = all.into_iter().filter_map(|w| {
        let title = w.title().unwrap_or_default();
        let handle = w.as_raw_hwnd();
        if title.is_empty() || w.process_id().is_ok_and(|p| p == ours) || state::cloaked(handle) {
            return None;
        }
        let minimized = state::minimized(handle);
        let large = |r: windows::Win32::Foundation::RECT| {
            r.right - r.left >= SMALLEST && r.bottom - r.top >= SMALLEST
        };
        (minimized || w.rect().is_ok_and(large)).then_some((w, title, minimized))
    });
    listed.collect()
}

/// "firefox.exe" is Firefox to who looks for it.
fn program(w: &Window) -> String {
    let name = w.process_name().unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

pub fn screens() -> Result<Vec<Screen>, String> {
    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    let mut all: Vec<Screen> = monitors
        .iter()
        .map(|m| Screen {
            id: monitor_id(m),
            name: m.name().unwrap_or_default(),
            window: false,
            about: match (m.width(), m.height()) {
                (Ok(w), Ok(h)) => format!("{w} × {h}"),
                _ => String::new(),
            },
            minimized: false,
        })
        .collect();
    all.extend(windows().into_iter().map(|(w, title, minimized)| Screen {
        id: window_id(&w),
        name: title,
        window: true,
        about: program(&w),
        minimized,
    }));
    Ok(all)
}

/// Takes the first picture and stops.
pub struct Once {
    to: mpsc::Sender<Small>,
    max: (u32, u32),
}

impl GraphicsCaptureApiHandler for Once {
    type Flags = (mpsc::Sender<Small>, (u32, u32));
    type Error = Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Error> {
        let (to, max) = ctx.flags;
        Ok(Self { to, max })
    }

    fn on_frame_arrived(&mut self, f: &mut Frame, c: InternalCaptureControl) -> Result<(), Error> {
        let mut b = f.buffer()?;
        let (w, h, stride) = (b.width(), b.height(), b.row_pitch() as usize);
        if let Some(px) = Pixels::new(b.as_raw_buffer(), w, h, stride, Order::Bgra) {
            let _ = self.to.send(small(px, self.max));
        }
        c.stop();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

pub fn preview(id: &str, max: (u32, u32)) -> Option<Small> {
    let (to, from) = mpsc::channel();
    let control = if id.starts_with('w') {
        let (w, ..) = windows().into_iter().find(|(w, ..)| window_id(w) == id)?;
        once(w, (to, max))
    } else {
        let all = Monitor::enumerate().ok()?;
        once(all.into_iter().find(|m| monitor_id(m) == id)?, (to, max))
    }?;
    let small = from.recv_timeout(FIRST_PICTURE).ok();
    // waits for its thread, which has nothing more to do
    let _ = control.stop();
    small
}

fn once<T>(
    item: T,
    flags: <Once as GraphicsCaptureApiHandler>::Flags,
) -> Option<CaptureControl<Once, Error>>
where
    T: TryInto<GraphicsCaptureItemType> + Send + 'static,
{
    let settings = Settings::new(
        item,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        flags,
    );
    Once::start_free_threaded(settings).ok()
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
