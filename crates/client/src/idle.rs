//! For how long nobody touched this computer, whatever the program they use:
//! someone who plays with the window of a call on another screen is not
//! absent.

use std::time::Duration;

#[cfg(target_os = "linux")]
#[path = "idle/linux.rs"]
mod system;

#[cfg(windows)]
#[expect(unsafe_code, reason = "system calls without a safe version")]
mod system {
    use super::Duration;
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    pub async fn unused() -> Option<Duration> {
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: it writes to `last`, whose size it is told
        let now = unsafe { (GetLastInputInfo(&mut last) != 0).then(|| GetTickCount()) };
        // both go back to 0 after 49 days
        now.map(|now| Duration::from_millis(now.wrapping_sub(last.dwTime).into()))
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::Duration;
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};

    pub async fn unused() -> Option<Duration> {
        let any = CGEventType(u32::MAX);
        let here = CGEventSourceStateID::CombinedSessionState;
        let secs = CGEventSource::seconds_since_last_event_type(here, any);
        Duration::try_from_secs_f64(secs).ok()
    }
}

// a browser only tells a page with the user's permission
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod system {
    pub async fn unused() -> Option<super::Duration> {
        None
    }
}

/// `None` when the system cannot say. On Linux, the first answer may be.
pub async fn unused() -> Option<Duration> {
    system::unused().await
}
