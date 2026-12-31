//! What the app asks of Windows; elsewhere, nothing to do.

/// Write to the terminal that the app was started from, if any. `hearth.exe`
/// is no console program, or Windows would open a terminal with it. To call
/// right before writing and ending: closing the terminal stops what is
/// attached to it.
pub fn use_terminal() {
    #[cfg(windows)]
    system::use_terminal();
}

/// Whether a program fills the screen: a game, a film, slides.
pub fn is_full_screen() -> bool {
    #[cfg(windows)]
    return system::is_full_screen();
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "system calls without a safe version")]
mod system {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };

    pub fn use_terminal() {
        // SAFETY: they take constants, and nothing of ours is given to them
        unsafe {
            let sent = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|h| GetStdHandle(h));
            // else to a file or another program
            if sent.iter().all(|h| h.is_null()) {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    pub fn is_full_screen() -> bool {
        let mut state = 0;
        // SAFETY: it writes to `state`
        let known = unsafe { SHQueryUserNotificationState(&mut state) } >= 0;
        let full = [
            QUNS_BUSY,
            QUNS_RUNNING_D3D_FULL_SCREEN,
            QUNS_PRESENTATION_MODE,
        ];
        known && full.contains(&state)
    }
}
