//! The proxies the system chooses for an address: on many corporate
//! networks a script (PAC) decides. The system fetches it and runs it, so
//! that no script from the network runs in the app.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(any(target_os = "android", target_os = "ios"), path = "none.rs")]
mod imp;

/// What the system answered for an address.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// By preference, as `http://host:port`, `host:port` or `direct://`.
    /// Empty when the system has no say: no script, or it could not run it.
    pub proxies: Vec<String>,
    /// The network itself named the script (WPAD), not the settings.
    pub discovered: bool,
}

/// The proxies for `url`, as `https://host:port/`.
pub async fn find(url: String) -> Found {
    match imp::find(url).await {
        Ok(f) => f,
        Err(e) => {
            tracing::debug!("net: no proxies from the system: {e:#}");
            Found::default()
        }
    }
}

/// A script on a local web server, run by the system.
#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::imp::run_script;
    use std::io::{Read, Write};

    #[test]
    fn runs_a_script() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let script = format!("http://{}/proxy.pac", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let pac = r#"function FindProxyForURL(url, host) {
                return host == "relay.example" ? "PROXY one:8080; PROXY two:3128" : "DIRECT";
            }"#;
            for s in l.incoming() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0; 4096]);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{pac}",
                    pac.len()
                );
            }
        });
        let run = |url: &str| -> Vec<_> {
            let found = run_script(Some(&script), url).unwrap();
            let proxies = found.iter().map(|p| super::super::Route::parse(p).unwrap());
            proxies.map(|r| format!("{r:?}")).collect()
        };
        let two = run("https://relay.example:443/");
        assert_eq!(two.len(), 2, "{two:?}");
        assert!(two[0].contains("one:8080"), "{two:?}");
        assert!(two[1].contains("two:3128"), "{two:?}");
        assert_eq!(run("https://other.example:443/"), ["Direct"]);
    }
}
