//! Media Foundation, which has the cameras and the codecs of Windows.

#![expect(unsafe_code, reason = "calls Media Foundation")]

use std::marker::PhantomData;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, PWSTR};

pub fn why(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {e}")
}

/// Media Foundation, for this thread: it stays there, as does what holds it.
pub struct Started {
    /// Whether COM is to be left: not if another part of the app, such as the
    /// sound, had started it here in its own way.
    com: bool,
    _here: PhantomData<*const ()>,
}

impl Started {
    pub fn new() -> Result<Self, String> {
        // SAFETY: balanced by `drop`, on the same thread: neither this nor
        // what holds it can be sent to another.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED);
            if com != RPC_E_CHANGED_MODE {
                com.ok().map_err(why("COM"))?;
            }
            let com = com.is_ok();
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                if com {
                    CoUninitialize();
                }
                return Err(why("Media Foundation")(e));
            }
            Ok(Self {
                com,
                _here: PhantomData,
            })
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: started by `new`.
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;

    #[test]
    fn it_starts_where_the_sound_has_started_com() {
        let there = std::thread::spawn(|| {
            // SAFETY: undone below, on the same thread.
            let sound = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            assert!(sound.is_ok());
            for _ in 0..2 {
                assert!(!Started::new().unwrap().com);
            }
            // SAFETY: started above.
            unsafe { CoUninitialize() };
            assert!(Started::new().unwrap().com);
        });
        there.join().unwrap();
    }
}
