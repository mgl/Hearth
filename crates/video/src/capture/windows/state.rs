//! What the window manager says of a window.

#![expect(unsafe_code, reason = "calls the window manager")]

use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_SHOWNOACTIVATE, ShowWindow};

/// Hidden though it says it is visible: on another desktop, or of an app that
/// sleeps.
pub fn cloaked(window: *mut c_void) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: this attribute is a `u32`, and the size given is that of one; a
    // window that is gone is an error, not a fault.
    let asked = unsafe {
        DwmGetWindowAttribute(
            HWND(window),
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    asked.is_ok() && cloaked != 0
}

/// Put away in the task bar.
pub fn minimized(window: *mut c_void) -> bool {
    // SAFETY: takes any handle, and answers no for one that is not a window.
    unsafe { IsIconic(HWND(window)) }.as_bool()
}

/// Bring back a window put away, without giving it the keyboard.
pub fn restore(window: *mut c_void) {
    // SAFETY: takes any handle, and does nothing for one that is not a window.
    let _ = unsafe { ShowWindow(HWND(window), SW_SHOWNOACTIVATE) };
}
