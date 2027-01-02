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

/// The left, top, right and bottom of a rectangle on the screens.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy)]
struct Sides(i32, i32, i32, i32);

/// Where the part of a window that is `seen` is in a picture of the `whole`
/// window, which is `drawn` wide and high: smaller than on the screen when
/// the system enlarges the window. Left, top, width and height; `None` if
/// the part is not inside the window.
#[cfg(any(windows, test))]
fn part_seen(whole: Sides, seen: Sides, drawn: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    // rounded to the nearest: a picture may be a pixel off, not a row short
    let along = |at: i32, from: i32, to: i32, drawn: u32| {
        let (at, length) = (
            i128::from(at) - i128::from(from),
            i128::from(to) - i128::from(from),
        );
        let inside = length > 0 && (0..=length).contains(&at);
        let scaled = (at * i128::from(drawn) * 2 + length) / (length * 2).max(1);
        u32::try_from(scaled).ok().filter(|_| inside)
    };
    let left = along(seen.0, whole.0, whole.2, drawn.0)?;
    let right = along(seen.2, whole.0, whole.2, drawn.0)?;
    let top = along(seen.1, whole.1, whole.3, drawn.1)?;
    let bottom = along(seen.3, whole.1, whole.3, drawn.1)?;
    let (width, height) = (right.checked_sub(left)?, bottom.checked_sub(top)?);
    (width > 0 && height > 0).then_some((left, top, width, height))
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
    use super::{Sides, part_seen, program};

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

    #[test]
    fn the_part_seen_of_a_window_is_found_in_its_picture() {
        // as on the screen: the margins on three sides are left out
        let whole = Sides(100, 50, 900, 650);
        let seen = Sides(107, 50, 893, 643);
        assert_eq!(part_seen(whole, seen, (800, 600)), Some((7, 0, 786, 593)));
        assert_eq!(part_seen(whole, whole, (800, 600)), Some((0, 0, 800, 600)));
        // enlarged by half by the system: the picture is of the smaller one
        let whole = Sides(-300, 150, 900, 1050);
        let seen = Sides(-288, 150, 888, 1038);
        assert_eq!(part_seen(whole, seen, (800, 600)), Some((8, 0, 784, 592)));
        // to the nearest pixel
        assert_eq!(
            part_seen(Sides(0, 0, 3, 3), Sides(1, 1, 3, 3), (2, 2)),
            Some((1, 1, 1, 1))
        );
        // nothing left once rounded
        let seen = Sides(1, 3, 4, 4);
        assert_eq!(part_seen(Sides(0, 0, 4, 4), seen, (2, 2)), None);
    }

    #[test]
    fn a_part_that_is_not_in_the_window_is_none() {
        let whole = Sides(100, 50, 900, 650);
        for seen in [
            Sides(99, 50, 900, 650),
            Sides(100, 49, 900, 650),
            Sides(100, 50, 901, 650),
            Sides(100, 50, 900, 651),
            Sides(500, 50, 500, 650),
            Sides(100, 300, 900, 300),
            Sides(600, 50, 500, 650),
            Sides(100, 400, 900, 300),
        ] {
            assert_eq!(part_seen(whole, seen, (800, 600)), None, "{seen:?}");
        }
        // a window of no size, and positions at the ends of what there is
        assert_eq!(
            part_seen(Sides(5, 5, 5, 5), Sides(5, 5, 5, 5), (10, 10)),
            None
        );
        assert_eq!(
            part_seen(Sides(0, 0, -4, 4), Sides(0, 0, 0, 4), (4, 4)),
            None
        );
        let far = Sides(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        assert_eq!(
            part_seen(far, far, (u32::MAX, 1)),
            Some((0, 0, u32::MAX, 1))
        );
    }
}
