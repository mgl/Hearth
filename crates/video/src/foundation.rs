//! Media Foundation, which has the cameras and the codecs of Windows.

#![expect(unsafe_code, reason = "calls Media Foundation")]

use std::marker::PhantomData;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, PWSTR};

pub fn why(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {e}")
}

/// Media Foundation, for this thread: it stays there, as does what holds it.
pub struct Started(PhantomData<*const ()>);

impl Started {
    pub fn new() -> Result<Self, String> {
        // SAFETY: balanced by `drop`, on the same thread: neither this nor
        // what holds it can be sent to another.
        unsafe {
            (CoInitializeEx(None, COINIT_MULTITHREADED).ok()).map_err(why("COM"))?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                CoUninitialize();
                return Err(why("Media Foundation")(e));
            }
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: started by `new`.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

/// Two numbers in one attribute.
pub fn two(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

/// What a list given by Media Foundation has, which is then freed.
///
/// # Safety
/// The list, if there is one, has `count` entries, and nobody else frees it.
pub unsafe fn taken(list: *mut Option<IMFActivate>, count: u32) -> Vec<IMFActivate> {
    if list.is_null() {
        return Vec::new();
    }
    // SAFETY: each entry is read once, and the list is freed once.
    unsafe {
        let all = (0..count as usize)
            .filter_map(|i| std::ptr::read(list.add(i)))
            .collect();
        CoTaskMemFree(Some(list.cast()));
        all
    }
}

/// A text among the attributes.
pub fn text(a: &IMFActivate, key: &GUID) -> Option<String> {
    let (mut text, mut len) = (PWSTR::null(), 0);
    // SAFETY: the string is given by the call, read, then freed once.
    unsafe {
        a.GetAllocatedString(key, &mut text, &mut len).ok()?;
        let read = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        Some(read)
    }
}
