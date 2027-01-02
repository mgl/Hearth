//! Cameras and screens. Pictures go to a [`Slot`], from which the encoder
//! takes the latest when it is ready for one.

mod raw;
mod slot;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(any(windows, target_os = "macos", test))]
mod camera;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod none;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use none as platform;

pub use crate::picture::Small;
pub use raw::{Layout, Raw};
pub use slot::{Slot, Taken};

use crate::ladder::Format;
use std::sync::Arc;

/// A camera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// A screen, or a window, to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub id: String,
    /// The title of a window, the model of a screen; empty where the system
    /// does not say.
    pub name: String,
    pub window: bool,
    /// What tells it from the others: the program of a window, the size of a
    /// screen. Empty where the system does not say.
    pub about: String,
    /// A window put away: it has no picture until it is brought back.
    pub minimized: bool,
}

/// The name of a program from that of its file: "firefox.exe" is Firefox to
/// who looks for it. Empty for the program that only holds the windows of
/// others, such as the system's settings.
#[cfg(any(windows, test))]
fn program(file: &str) -> String {
    let name = match file
        .len()
        .checked_sub(4)
        .and_then(|at| file.split_at_checked(at))
    {
        Some((name, end)) if end.eq_ignore_ascii_case(".exe") => name,
        _ => file,
    };
    if name.eq_ignore_ascii_case("ApplicationFrameHost") {
        return String::new();
    }
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// The system asks what to show itself, in a dialog of its own: there is no
/// list to choose from.
pub const SYSTEM_PICKS: bool = cfg!(target_os = "linux");

/// A capture in progress, until it is dropped.
pub struct Capture(#[allow(dead_code)] platform::Capture);

/// May take a second; not for the UI's thread.
pub fn cameras() -> Result<Vec<Device>, String> {
    platform::cameras()
}

/// What can be shown; empty where the [system asks](SYSTEM_PICKS).
pub fn screens() -> Result<Vec<Screen>, String> {
    platform::screens()
}

/// What a [screen or a window](Screen::id) shows now, made to fit in `max`;
/// `None` if it has nothing to show, or is gone. Takes up to half a second;
/// not for the UI's thread.
pub fn preview(id: &str, max: (u32, u32)) -> Option<Small> {
    platform::preview(id, max)
}

/// Who gets a sound as it plays: one channel, 48,000 samples per second.
pub type Listener = Box<dyn FnMut(&[f32]) + Send>;

/// A sound being captured, until it is dropped.
pub struct Sound(#[allow(dead_code)] platform::Sound);

/// What the computer plays besides this program, whose own sound is the voices
/// of the call; for a window, what its program plays, where the system can
/// tell. `of` is a [`Screen::id`].
pub fn sound(of: Option<&str>, to: Listener) -> Result<Sound, String> {
    platform::sound(of, to).map(Sound)
}

/// Open a camera, the first one if `id` is not there. What stops it later is
/// told by the slot ([`Taken::Ended`]).
pub fn camera(id: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Capture, String> {
    platform::camera(id, format, to).map(Capture)
}

/// Show a screen or a window, the main screen without an `id`. Waits for
/// the user where the [system asks](SYSTEM_PICKS): `Ok(None)` if they
/// changed their mind.
pub fn screen(id: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Option<Capture>, String> {
    Ok(platform::screen(id, format, to)?.map(Capture))
}

#[cfg(test)]
mod tests {
    use super::program;

    #[test]
    fn a_program_is_named_without_its_file_ending() {
        for (file, name) in [
            ("firefox.exe", "Firefox"),
            ("Explorer.EXE", "Explorer"),
            ("éditeur.Exe", "Éditeur"),
            ("Code", "Code"),
            ("exe", "Exe"),
            (".exe", ""),
            ("", ""),
            ("ApplicationFrameHost.exe", ""),
            ("applicationframehost", ""),
        ] {
            assert_eq!(program(file), name, "{file}");
        }
    }
}
