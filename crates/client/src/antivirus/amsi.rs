//! What Windows asks the antivirus.

use super::{Answer, Why, means};
use std::ptr::null_mut;
use windows_sys::Win32::System::Antimalware::{AmsiInitialize, AmsiScanBuffer, AmsiUninitialize};
use windows_sys::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::core::HRESULT;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|c| *c != 0).chain([0]).collect()
}

fn done(what: &str, code: HRESULT) -> Option<()> {
    if code < 0 {
        tracing::warn!("antivirus: {what}: {code:#x}");
    }
    (code >= 0).then_some(())
}

pub fn scan(data: &[u8], name: &str) -> Answer {
    // on a thread of its own: antiviruses are COM components, and what
    // they leave on a thread is not for those that run our tasks
    let result = std::thread::scope(|s| s.spawn(|| ask(data, name)).join());
    match result {
        Ok(Some(result)) => means(result),
        _ => Answer::Missed(Why::NoAnswer),
    }
}

fn ask(data: &[u8], name: &str) -> Option<i32> {
    let len = u32::try_from(data.len()).ok()?;
    let (us, name) = (wide("Hearth"), wide(name));
    // SAFETY: this thread is ours, and only leaves COM below
    done("COM", unsafe {
        CoInitializeEx(null_mut(), COINIT_MULTITHREADED as u32)
    })?;
    let mut context = null_mut();
    // SAFETY: the name ends with a zero, and both outlive the call
    let ready = done("no interface", unsafe {
        AmsiInitialize(us.as_ptr(), &mut context)
    });
    let result = ready.and_then(|()| {
        let mut result = 0;
        // SAFETY: the context was just made, `len` is the length of
        // `data`, the name ends with a zero, and all outlive the call
        let code = unsafe {
            AmsiScanBuffer(
                context,
                data.as_ptr().cast(),
                len,
                name.as_ptr(),
                null_mut(),
                &mut result,
            )
        };
        // SAFETY: nothing uses the context after this
        unsafe { AmsiUninitialize(context) };
        done("no answer", code).map(|()| result)
    });
    // SAFETY: it was started above, on this thread
    unsafe { CoUninitialize() };
    result
}
