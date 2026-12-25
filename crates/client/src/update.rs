//! Updates of the desktop app, from the releases on GitHub.
//!
//! A release lists its files in `SHA256SUMS`, and signs that list. The app
//! knows the public key from its build (`HEARTH_UPDATE_KEY`, see
//! CONTRIBUTING.md): one built without it never looks for updates. Neither GitHub nor
//! the network is trusted, only the key: the version, taken from the names in
//! the signed list, must be newer than this one, so an old release cannot be
//! passed off as an update.

use crate::api::{ProxyMode, ProxySettings};
use anyhow::{Context, Result, ensure};
use hearth_crypto::prims::sha256;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const LATEST: &str = "https://github.com/mgl/hearth/releases/latest/download";
/// Where to download by hand.
pub const PAGE: &str = "https://github.com/mgl/hearth/releases/latest";
const KEY: Option<&str> = given(option_env!("HEARTH_UPDATE_KEY"));
/// The file of a release for this system, after its version.
const SUFFIX: &str = if cfg!(windows) {
    "-windows-x86_64-setup.exe"
} else if cfg!(target_os = "macos") {
    "-macos-arm64.zip"
} else {
    "-linux-x86_64.tar.gz"
};
/// 64 KiB and 512 MiB.
const MAX_LIST: u64 = 65_536;
const MAX_FILE: u64 = 536_870_912;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    file: String,
    sha256: [u8; 32],
}

/// The key, unless it is empty: what the release workflow gives when the
/// repository has none.
const fn given(key: Option<&str>) -> Option<&str> {
    match key {
        Some(key) if !key.is_empty() => Some(key),
        _ => None,
    }
}

/// Whether this build looks for updates.
pub const ENABLED: bool = KEY.is_some();

/// The latest release, when it is newer than this app, looked for through
/// `proxy`. Blocks.
pub fn check(proxy: &ProxySettings) -> Result<Option<Update>> {
    let Some(key) = KEY else { return Ok(None) };
    let key = public_key(key).context("HEARTH_UPDATE_KEY")?;
    check_at(LATEST, &key, env!("CARGO_PKG_VERSION"), proxy)
}

fn check_at(
    base: &str,
    key: &[u8; 32],
    current: &str,
    proxy: &ProxySettings,
) -> Result<Option<Update>> {
    let list = get(&format!("{base}/SHA256SUMS"), MAX_LIST, proxy)?;
    let signature = get(&format!("{base}/SHA256SUMS.sig"), 64, proxy)?;
    let signature = signature[..].try_into().context("size of the signature")?;
    hearth_crypto::identity::verify(key, &list, signature)
        .map_err(|_| anyhow::anyhow!("the list of files is not signed by Hearth"))?;
    let update = find(std::str::from_utf8(&list)?, SUFFIX).context("no file for this system")?;
    let newer = version(&update.version) > version(current);
    Ok(newer.then_some(update))
}

/// The file ending in `suffix` among lines of `sha256sum`.
fn find(list: &str, suffix: &str) -> Option<Update> {
    list.lines().find_map(|line| {
        let (hash, file) = line.split_once("  ")?;
        let v = file.strip_prefix("hearth-")?.strip_suffix(suffix)?;
        version(v)?;
        Some(Update {
            version: v.into(),
            file: file.into(),
            sha256: unhex(hash)?,
        })
    })
}

/// `X.Y.Z`: pre-releases are never the latest release.
fn version(v: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = v
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// The Ed25519 key in what `openssl pkey -pubout` prints, without its first
/// and last lines: base64 of a fixed header and the key.
fn public_key(base64: &str) -> Option<[u8; 32]> {
    const DIGITS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let digits = base64.strip_suffix('=')?;
    let mut bytes = Vec::with_capacity(45);
    let mut bits = 0u32;
    for (i, c) in digits.chars().enumerate() {
        bits = (bits << 6) + DIGITS.find(c)? as u32;
        if i % 4 > 0 {
            bytes.push((bits >> (6 - 2 * (i % 4))) as u8);
        }
    }
    let key = bytes.strip_prefix(b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00")?;
    key.try_into().ok()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let digits = s.as_bytes().as_chunks::<2>();
    let bytes = digits.0.iter().map(|d| {
        let d = std::str::from_utf8(d).ok()?;
        u8::from_str_radix(d, 16).ok()
    });
    let bytes: Vec<u8> = bytes.collect::<Option<_>>()?;
    bytes.try_into().ok().filter(|_| digits.1.is_empty())
}

impl Update {
    /// Download the update to `dir`. Blocks.
    pub fn download(&self, dir: &Path, proxy: &ProxySettings) -> Result<PathBuf> {
        self.download_from(LATEST, dir, proxy)
    }

    fn download_from(&self, base: &str, dir: &Path, proxy: &ProxySettings) -> Result<PathBuf> {
        let bytes = get(&format!("{base}/{}", self.file), MAX_FILE, proxy)?;
        ensure!(sha256(&[&bytes]) == self.sha256, "{} is damaged", self.file);
        let path = dir.join(&self.file);
        std::fs::write(&path, bytes)?;
        Ok(path)
    }
}

/// Whether [`install`] works here. On Linux, the system's packages do it.
pub const INSTALLS: bool = cfg!(any(windows, target_os = "macos"));

/// Install a downloaded update over the running app, which must then quit:
/// it starts again by itself.
pub fn install(file: &Path) -> Result<()> {
    if cfg!(windows) {
        // the setup closes the app if it is still there
        Command::new(file)
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/UPDATE=yes",
            ])
            .spawn()?;
        return Ok(());
    }
    ensure!(cfg!(target_os = "macos"), "the system's packages do it");
    let exe = std::env::current_exe()?;
    // Hearth.app/Contents/MacOS/hearth
    let app = exe.ancestors().nth(3).context("not in Hearth.app")?;
    replace_app(file, app)?;
    // once this one is gone: one app runs per profile
    let wait = "while kill -0 $1 2>/dev/null; do sleep 0.2; done; open \"$2\"";
    Command::new("/bin/sh")
        .args(["-c", wait, "sh", &std::process::id().to_string()])
        .arg(app)
        .spawn()?;
    Ok(())
}

/// Put the app of the archive `zip` in the place of `app`, or leave it as it
/// was.
fn replace_app(zip: &Path, app: &Path) -> Result<()> {
    let name = app.file_name().context("not in Hearth.app")?;
    // beside it: a rename does not cross disks
    let work = app.with_extension("update");
    let _ = std::fs::remove_dir_all(&work);
    let replace = || {
        let unzip = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .args([zip, &work])
            .status()?;
        ensure!(unzip.success(), "could not unpack the update");
        let old = work.join("old");
        std::fs::rename(app, &old)?;
        std::fs::rename(work.join(name), app).inspect_err(|_| {
            let _ = std::fs::rename(&old, app);
        })?;
        Ok(())
    };
    let done = replace();
    let _ = std::fs::remove_dir_all(&work);
    done
}

/// The proxy to download through, as for the relay.
fn proxy_of(p: &ProxySettings) -> Result<Option<ureq::Proxy>> {
    Ok(match p.mode {
        ProxyMode::System => ureq::Proxy::try_from_env(),
        ProxyMode::Off => None,
        ProxyMode::Manual => {
            let server = p.server().context("not the address of an HTTP proxy")?;
            let (host, port) = server.rsplit_once(':').context("no port")?;
            let mut proxy = ureq::Proxy::builder(ureq::ProxyProtocol::Http)
                .host(host)
                .port(port.parse()?)
                // it looks the name up
                .resolve_target(false);
            if !p.user.is_empty() {
                proxy = proxy.username(&p.user).password(&p.password);
            }
            Some(proxy.build()?)
        }
    })
}

fn get(url: &str, max: u64, proxy: &ProxySettings) -> Result<Vec<u8>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .proxy(proxy_of(proxy)?)
        .https_only(!cfg!(test))
        .user_agent("hearth")
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_mins(30)))
        .build()
        .into();
    let mut response = agent.get(url).call()?;
    // the limit is an error, not a cut
    Ok(response.body_mut().with_config().limit(max).read_to_vec()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::identity::Identity;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};

    const NONE: ProxySettings = ProxySettings {
        mode: ProxyMode::Off,
        address: String::new(),
        user: String::new(),
        password: String::new(),
    };

    #[test]
    fn downloads_go_through_the_chosen_proxy() {
        assert!(proxy_of(&NONE).unwrap().is_none());
        let mut p = ProxySettings {
            mode: ProxyMode::Manual,
            address: "http://proxy.corp:3128".into(),
            ..NONE
        };
        let proxy = proxy_of(&p).unwrap().unwrap();
        assert_eq!((proxy.host(), proxy.port()), ("proxy.corp", 3128));
        assert!(proxy.username().is_none() && !proxy.resolve_target());
        (p.user, p.password) = ("alice".into(), "open sesame".into());
        let proxy = proxy_of(&p).unwrap().unwrap();
        let login = (proxy.username(), proxy.password());
        assert_eq!(login, (Some("alice"), Some("open sesame")));
        p.address.clear();
        assert!(proxy_of(&p).is_err(), "rather nothing than direct");
    }

    /// Serves `files` over HTTP, and returns its address.
    fn site(files: HashMap<String, Vec<u8>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while !lines.next().unwrap().unwrap().is_empty() {}
                let path = first.split(' ').nth(1).unwrap();
                let (status, body) = match files.get(&path[1..]) {
                    Some(body) => ("200 OK", &body[..]),
                    None => ("404 Not Found", &[][..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                let _ = stream.write_all(body);
            }
        });
        format!("http://{addr}")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A release `0.2.0` with a file for this system, signed by `key`.
    fn release(key: &Identity) -> HashMap<String, Vec<u8>> {
        let file = format!("hearth-0.2.0{SUFFIX}");
        let list = format!(
            "{}  hearth-relay-0.9.0{SUFFIX}\n{}  {file}\n",
            hex(&[0; 32]),
            hex(&sha256(&[b"the app"]))
        );
        HashMap::from([
            ("SHA256SUMS.sig".into(), key.sign(list.as_bytes()).to_vec()),
            ("SHA256SUMS".into(), list.into_bytes()),
            (file, b"the app".to_vec()),
        ])
    }

    #[test]
    fn a_newer_release_is_found_and_downloaded() {
        let key = Identity::generate();
        let at = site(release(&key));
        for (current, newer) in [("0.1.9", true), ("0.2.0", false), ("0.10.0", false)] {
            let found = check_at(&at, &key.public, current, &NONE).unwrap();
            assert_eq!(found.is_some(), newer, "{current}");
        }
        let update = check_at(&at, &key.public, "0.1.0", &NONE).unwrap().unwrap();
        assert_eq!(update.version, "0.2.0");
        let dir = std::env::temp_dir().join(format!("hearth-update-{}", hex(&key.public[..8])));
        std::fs::create_dir_all(&dir).unwrap();
        let path = update.download_from(&at, &dir, &NONE).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"the app");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_what_the_key_signed_is_accepted() {
        let key = Identity::generate();
        let refused = |files| check_at(&site(files), &key.public, "0.1.0", &NONE).unwrap_err();
        assert!(
            refused(release(&Identity::generate()))
                .to_string()
                .contains("not signed")
        );
        let mut changed = release(&key);
        changed.get_mut("SHA256SUMS").unwrap()[0] = b'1';
        assert!(refused(changed).to_string().contains("not signed"));
        let mut unsigned = release(&key);
        unsigned.remove("SHA256SUMS.sig");
        refused(unsigned);
    }

    #[test]
    fn a_file_over_the_limit_is_refused_not_cut() {
        let at = site(HashMap::from([("ten".into(), vec![b'0'; 10])]));
        let ten = format!("{at}/ten");
        assert_eq!(get(&ten, 10, &NONE).unwrap().len(), 10);
        get(&ten, 9, &NONE).unwrap_err();
    }

    #[test]
    fn a_damaged_file_is_not_kept() {
        let key = Identity::generate();
        let mut files = release(&key);
        files.insert(format!("hearth-0.2.0{SUFFIX}"), b"another app".to_vec());
        let at = site(files);
        let update = check_at(&at, &key.public, "0.1.0", &NONE).unwrap().unwrap();
        let dir = std::env::temp_dir();
        let error = update.download_from(&at, &dir, &NONE).unwrap_err();
        assert!(error.to_string().contains("damaged"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_app_is_replaced_or_left_as_it_was() {
        let dir = std::env::temp_dir().join(format!("hearth-replace-{}", std::process::id()));
        let (app, new) = (dir.join("Hearth.app"), dir.join("new/Hearth.app"));
        for (app, version) in [(&app, "old"), (&new, "new")] {
            std::fs::create_dir_all(app).unwrap();
            std::fs::write(app.join("version"), version).unwrap();
        }
        let installed = || std::fs::read_to_string(app.join("version")).unwrap();
        let zip = dir.join("update.zip");
        std::fs::write(&zip, "not an archive").unwrap();
        assert!(replace_app(&zip, &app).is_err());
        assert_eq!(installed(), "old");
        let zipped = Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--keepParent"])
            .args([&new, &zip])
            .status();
        assert!(zipped.unwrap().success());
        replace_app(&zip, &app).unwrap();
        assert_eq!(installed(), "new");
        assert!(!app.with_extension("update").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_key_is_no_key() {
        assert_eq!(given(Some("key")), Some("key"));
        assert_eq!(given(Some("")), None);
        assert_eq!(given(None), None);
    }

    #[test]
    fn lists_and_keys_are_read_strictly() {
        assert_eq!(version("1.20.3"), Some([1, 20, 3]));
        for v in ["", "1.2", "1.2.3.4", "1.2.3-rc.1", "relay-1.2.3"] {
            assert_eq!(version(v), None, "{v}");
        }
        assert_eq!(unhex(&hex(&[0xa5; 32])), Some([0xa5; 32]));
        for s in ["", "a5", &"a".repeat(65), &"g".repeat(64)] {
            assert_eq!(unhex(s), None, "{s}");
        }
        assert_eq!(find("no list", SUFFIX), None);
    }

    #[test]
    fn a_signature_made_by_openssl_is_accepted() {
        // the commands of CONTRIBUTING.md and release.yml, with a key thrown away
        let key =
            public_key("MCowBQYDK2VwAyEATjXn84Zw5NxSlXjxnllwF5qSl5xOYaSqQf1w2uvc8e8=").unwrap();
        let signature = [
            65, 95, 59, 20, 52, 66, 32, 232, 102, 132, 240, 196, 62, 115, 191, 15, 71, 165, 182, 5,
            122, 69, 108, 210, 31, 9, 183, 4, 91, 63, 79, 62, 251, 142, 15, 127, 38, 22, 91, 115,
            88, 225, 195, 195, 222, 211, 118, 29, 109, 186, 38, 160, 33, 37, 55, 29, 203, 208, 200,
            31, 147, 42, 11, 15,
        ];
        hearth_crypto::identity::verify(&key, b"abc\n", &signature).unwrap();
        for wrong in [
            "",
            "=",
            "!CowBQYDK2VwAyEATjXn84Zw5NxSlXjxnllwF5qSl5xOYaSqQf1w2uvc8e8=",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ] {
            assert_eq!(public_key(wrong), None, "{wrong}");
        }
    }
}
