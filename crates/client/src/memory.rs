//! Memory that the libraries of the system hold for later.

#![cfg_attr(
    any(windows, all(target_os = "linux", target_env = "gnu")),
    expect(unsafe_code, reason = "system calls without a safe version")
)]

/// Give what nothing uses any more back to the system. The allocator of the
/// program, if it has its own, is left to it.
pub fn trim() {
    // the graphics libraries use that of the C library
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it may be called at any time, from any thread
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(windows)]
    // SAFETY: it only concerns this process, and what is still used comes
    // back when it is
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
