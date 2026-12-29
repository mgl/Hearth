//! WinHTTP: the script the Windows settings name, or the one the network
//! announces when they say to look for it (WPAD). A proxy set by hand is
//! read elsewhere (`Matcher::from_system`).

#![expect(unsafe_code, reason = "calls WinHTTP")]

use super::Found;
use anyhow::{Result, bail};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{GetLastError, GlobalFree};
use windows_sys::Win32::Networking::WinHttp::*;

pub async fn find(url: String) -> Result<Found> {
    tokio::task::spawn_blocking(move || find_blocking(&url)).await?
}

fn find_blocking(url: &str) -> Result<Found> {
    let mut settings = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: writes to the structure given
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut settings) } == 0 {
        bail!("winhttp: no settings ({})", last_error());
    }
    let script = take(settings.lpszAutoConfigUrl);
    take(settings.lpszProxy);
    take(settings.lpszProxyBypass);
    if let Some(script) = script {
        match run_script(Some(&script), url) {
            Ok(proxies) => {
                return Ok(Found {
                    proxies,
                    discovered: false,
                });
            }
            Err(e) => tracing::warn!("net: the proxy script {script} failed: {e:#}"),
        }
    }
    if settings.fAutoDetect == 0 {
        return Ok(Found::default());
    }
    Ok(Found {
        proxies: run_script(None, url)?,
        discovered: true,
    })
}

/// What the script at `script` answers for `url`, or the network's own.
pub fn run_script(script: Option<&str>, url: &str) -> Result<Vec<String>> {
    let url = wide(url);
    let script = script.map(wide);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    match &script {
        Some(s) => {
            options.dwFlags = WINHTTP_AUTOPROXY_CONFIG_URL;
            options.lpszAutoConfigUrl = s.as_ptr();
        }
        None => {
            options.dwFlags = WINHTTP_AUTOPROXY_AUTO_DETECT;
            options.dwAutoDetectFlags =
                WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
        }
    }
    let agent = wide("Hearth");
    // SAFETY: the strings end with a zero and outlive the calls, as do the
    // structures; the session is checked, then closed once after its use.
    let (ok, error, info) = unsafe {
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            bail!("winhttp: no session ({})", last_error());
        }
        let mut info = WINHTTP_PROXY_INFO::default();
        let ok = WinHttpGetProxyForUrl(session, url.as_ptr(), &mut options, &mut info);
        let error = last_error();
        WinHttpCloseHandle(session);
        (ok != 0, error, info)
    };
    let list = take(info.lpszProxy);
    take(info.lpszProxyBypass);
    if !ok {
        bail!("winhttp: no answer ({error})");
    }
    // no list: directly
    let list = list.unwrap_or("direct://".into());
    let list = list.split([';', ' ']).filter(|p| !p.is_empty());
    Ok(list.map(Into::into).collect())
}

fn last_error() -> u32 {
    // SAFETY: no precondition
    unsafe { GetLastError() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The text of a string WinHTTP allocated for us, freed.
fn take(s: *mut u16) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: not null, so a string that ends with a zero, ours to free once
    unsafe {
        let len = (0..).take_while(|&i| *s.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
        let left: *mut c_void = GlobalFree(s.cast());
        debug_assert_eq!(left, null_mut());
        Some(text)
    }
}
