//! CFNetwork: the script the network settings name. A proxy set by hand is
//! read elsewhere (`Matcher::from_system`).

#![expect(unsafe_code, reason = "calls CFNetwork")]

use super::Found;
use anyhow::{Context, Result, bail};
use objc2_cf_network::*;
use objc2_core_foundation::*;
use std::ffi::c_void;
use std::ptr::NonNull;

/// How long a script has to be fetched and to answer, in seconds.
const TIMEOUT: f64 = 3.0;

type Proxies = CFArray<CFDictionary<CFString, CFType>>;

pub async fn find(url: String) -> Result<Found> {
    tokio::task::spawn_blocking(move || find_blocking(&url)).await?
}

fn find_blocking(url: &str) -> Result<Found> {
    let target = parse(url)?;
    // SAFETY: a list of dictionaries with text keys, as documented
    let proxies = unsafe {
        let settings = CFNetworkCopySystemProxySettings().context("no proxy settings")?;
        let list = CFNetworkCopyProxiesForURL(&target, &settings);
        CFRetained::cast_unchecked::<Proxies>(list)
    };
    for p in proxies.iter() {
        // SAFETY: constants of CFNetwork
        let script = unsafe { p.get(kCFProxyAutoConfigurationURLKey) };
        if let Some(script) = script.and_then(|s| s.downcast::<CFURL>().ok()) {
            return Ok(Found {
                proxies: run_script(Some(&script.string().to_string()), url)?,
                discovered: false,
            });
        }
    }
    Ok(Found::default())
}

/// What the script at `script` answers for `url`.
pub fn run_script(script: Option<&str>, url: &str) -> Result<Vec<String>> {
    let script = parse(script.context("no script")?)?;
    let target = parse(url)?;
    let mut answer: Option<CFRetained<Proxies>> = None;
    let mut context = CFStreamClientContext {
        version: 0,
        info: (&raw mut answer).cast(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    let run_loop = CFRunLoop::current().context("no run loop")?;
    // SAFETY: `answered` runs on this thread's run loop only, while it runs
    // below; the source is invalidated before `answer` goes away.
    unsafe {
        let source = CFNetworkExecuteProxyAutoConfigurationURL(
            &script,
            &target,
            Some(answered),
            NonNull::from(&mut context),
        );
        run_loop.add_source(Some(&source), kCFRunLoopDefaultMode);
        CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, TIMEOUT, false);
        run_loop.remove_source(Some(&source), kCFRunLoopDefaultMode);
        source.invalidate();
    }
    let Some(answer) = answer else {
        bail!("the proxy script did not answer");
    };
    Ok(answer.iter().filter_map(|p| describe(&p)).collect())
}

/// Keeps the answer of a script, and stops waiting for it.
///
/// # Safety
/// Called by the run loop of [`run_script`], with its `answer` as `info`.
unsafe extern "C-unwind" fn answered(
    info: NonNull<c_void>,
    proxies: NonNull<CFArray>,
    error: *mut CFError,
) {
    if error.is_null() {
        // SAFETY: `info` is the `answer` of `run_script`, alive while its run
        // loop runs; the list is documented as in `find_blocking`.
        unsafe {
            let list = CFRetained::cast_unchecked::<Proxies>(CFRetained::retain(proxies));
            *info.cast::<Option<CFRetained<Proxies>>>().as_mut() = Some(list);
        }
    }
    if let Some(l) = CFRunLoop::current() {
        l.stop();
    }
}

/// `http://host:port`, `direct://`, or `other://` for a kind that cannot
/// tunnel.
fn describe(p: &CFDictionary<CFString, CFType>) -> Option<String> {
    // SAFETY: constants of CFNetwork
    let (kind, host, port, none, http, https) = unsafe {
        (
            p.get(kCFProxyTypeKey)?.downcast::<CFString>().ok()?,
            p.get(kCFProxyHostNameKey),
            p.get(kCFProxyPortNumberKey),
            kCFProxyTypeNone,
            kCFProxyTypeHTTP,
            kCFProxyTypeHTTPS,
        )
    };
    if *kind == *none {
        return Some("direct://".into());
    }
    let host = host?.downcast::<CFString>().ok()?;
    let port = port?.downcast::<CFNumber>().ok()?.as_i64()?;
    // HTTPS is what the proxy is for, not how to speak to it
    let scheme = if *kind == *http || *kind == *https {
        "http"
    } else {
        "other"
    };
    Some(format!("{scheme}://{host}:{port}"))
}

fn parse(url: &str) -> Result<CFRetained<CFURL>> {
    CFURL::from_string(None, &CFString::from_str(url), None)
        .with_context(|| format!("not an address: {url}"))
}
