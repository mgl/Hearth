//! Updates of the desktop app, from the releases on GitHub.
//!
//! A release lists its files in `SHA256SUMS`, and signs that list. The app
//! knows the public key from its build (`HEARTH_UPDATE_KEY`, see
//! CONTRIBUTING.md): one built without it never looks for updates. Neither GitHub nor
//! the network is trusted, only the key: the version, taken from the names in
//! the signed list, must be newer than this one, so an old release cannot be
//! passed off as an update.
//!
//! An update is downloaded to `updates` in the profile folder while the app
//! runs, with the signed list. The next start checks both again, installs it
//! before the profile is opened (`install`), and starts the new version. One
//! that does not start well gives its place back to the version before it.

mod fetch;
mod install;

use crate::api::ProxySettings;
use anyhow::{Context, Result, ensure};
use fetch::{download, get};
use hearth_crypto::prims::sha256;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where the releases are: `HEARTH_UPDATE_URL` at build time, to try an
/// update without publishing one.
const RELEASES: &str = match given(option_env!("HEARTH_UPDATE_URL")) {
    Some(url) => url,
    None => "https://github.com/mgl/hearth/releases",
};
const KEY: Option<&str> = given(option_env!("HEARTH_UPDATE_KEY"));
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The file of a release for this system, after its version.
const SUFFIX: &str = if cfg!(windows) {
    "-windows-x86_64-setup.exe"
} else if cfg!(target_os = "macos") {
    "-macos-arm64.zip"
} else {
    "-linux-x86_64.tar.gz"
};
const LIST: &str = "SHA256SUMS";
const SIGNATURE: &str = "SHA256SUMS.sig";
/// The version that could not be installed here, or did not start.
const REFUSED: &str = "refused";
/// 64 KiB and 512 MiB.
const MAX_LIST: u64 = 65_536;
const MAX_FILE: u64 = 536_870_912;

/// The folder of the updates, given to [`start`].
static DIR: OnceLock<PathBuf> = OnceLock::new();
/// The user asked for the update now.
static NOW: AtomicBool = AtomicBool::new(false);

/// The signed list of a release, and its file for this system.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Update {
    version: String,
    file: String,
    sha256: [u8; 32],
    list: Vec<u8>,
    signature: Vec<u8>,
}

/// What [`look`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// This version is downloaded: the next start installs it.
    Ready(String),
    /// This version is for the user to install, and why.
    ByHand(String, &'static str),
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

/// Where to download by hand.
pub fn page() -> String {
    format!("{RELEASES}/latest")
}

fn key() -> Option<[u8; 32]> {
    KEY.and_then(public_key)
}

/// Before anything else, once no other app runs on the profile in `data`:
/// install the update that waits, if `install`, or put the version before
/// this one back if this one does not start well. When true, the app must
/// quit: it starts again by itself.
pub fn start(data: &Path, install: bool) -> bool {
    let dir = DIR.get_or_init(|| data.join("updates"));
    let Some(key) = key() else { return false };
    match install::start(dir, &key, install) {
        Ok(quit) => quit,
        Err(e) => {
            tracing::warn!("could not update: {e:#}");
            false
        }
    }
}

/// [`finish`] is to install the update that waits: the app then quits.
pub fn now() {
    NOW.store(true, Ordering::Relaxed);
}

/// The app has saved everything and quits: after [`now`], install the update
/// that waits. The app starts again by itself, the update installed or not.
pub fn finish() {
    if !NOW.load(Ordering::Relaxed) {
        return;
    }
    let install = || {
        let (dir, key) = DIR.get().zip(key()).context("updates are off")?;
        let update = ready(dir, &key, VERSION).context("no update is ready")?;
        install::install(dir, &update)
    };
    if let Err(e) = install() {
        tracing::warn!("could not update: {e:#}");
        if let Err(e) = install::again() {
            tracing::warn!("could not start again: {e:#}");
        }
    }
}

/// This version works: it keeps its place.
pub fn works() {
    if let Some(dir) = DIR.get() {
        install::keep(dir);
    }
}

/// Look for a newer release, and download it if this app can install it,
/// through `proxy`. Blocks.
pub fn look(proxy: &ProxySettings) -> Result<Option<Found>> {
    let (Some(dir), Some(text)) = (DIR.get(), KEY) else {
        return Ok(None);
    };
    let key = public_key(text).context("HEARTH_UPDATE_KEY")?;
    look_at(RELEASES, dir, &key, VERSION, install::obstacle(), proxy)
}

fn look_at(
    base: &str,
    dir: &Path,
    key: &[u8; 32],
    current: &str,
    obstacle: Option<&'static str>,
    proxy: &ProxySettings,
) -> Result<Option<Found>> {
    let Some(update) = check(base, key, current, proxy)? else {
        return Ok(None);
    };
    let obstacle = obstacle.or_else(|| {
        let failed = refused(dir).as_ref() == Some(&update.version);
        failed.then_some("It could not be installed on this computer.")
    });
    if let Some(why) = obstacle {
        return Ok(Some(Found::ByHand(update.version, why)));
    }
    update.download(base, dir, proxy)?;
    Ok(Some(Found::Ready(update.version)))
}

/// Drop the update that waits: the user wants none.
pub fn forget() {
    if let Some(dir) = DIR.get() {
        clean(dir, |_| false);
    }
}

/// The latest release, when it is newer than `current`.
fn check(
    base: &str,
    key: &[u8; 32],
    current: &str,
    proxy: &ProxySettings,
) -> Result<Option<Update>> {
    let latest = format!("{base}/latest/download");
    let list = get(&format!("{latest}/{LIST}"), MAX_LIST, proxy)?;
    let signature = get(&format!("{latest}/{SIGNATURE}"), 64, proxy)?;
    let update = signed(list, signature, key)?;
    let newer = version(&update.version) > version(current);
    Ok(newer.then_some(update))
}

/// The update in `list`, once the signature is checked.
fn signed(list: Vec<u8>, signature: Vec<u8>, key: &[u8; 32]) -> Result<Update> {
    let bytes = signature[..].try_into().context("size of the signature")?;
    hearth_crypto::identity::verify(key, &list, bytes)
        .map_err(|_| anyhow::anyhow!("the list of files is not signed by Hearth"))?;
    let found = find(std::str::from_utf8(&list)?, SUFFIX).context("no file for this system")?;
    let (version, file, sha256) = found;
    Ok(Update {
        version,
        file,
        sha256,
        list,
        signature,
    })
}

/// The update downloaded to `dir`, checked as if it came from the network.
fn ready(dir: &Path, key: &[u8; 32], current: &str) -> Option<Update> {
    let read = |name| std::fs::read(dir.join(name)).ok();
    let update = signed(read(LIST)?, read(SIGNATURE)?, key).ok()?;
    let newer = version(&update.version) > version(current);
    let allowed = refused(dir).as_ref() != Some(&update.version);
    (newer && allowed && update.is_in(&dir.join(&update.file))).then_some(update)
}

fn refused(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(REFUSED)).ok()
}

/// Remove what is in `dir`, but for what `keep` says and what `install` needs.
fn clean(dir: &Path, keep: impl Fn(&str) -> bool) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let state = [REFUSED, install::TRIAL, install::PREVIOUS];
        if !state.contains(&&*name) && !keep(&name) {
            install::remove(&entry.path());
        }
    }
}

/// The version, name and hash of the file ending in `suffix` among lines of
/// `sha256sum`.
fn find(list: &str, suffix: &str) -> Option<(String, String, [u8; 32])> {
    list.lines().find_map(|line| {
        let (hash, file) = line.split_once("  ")?;
        let v = file.strip_prefix("hearth-")?.strip_suffix(suffix)?;
        version(v)?;
        Some((v.into(), file.into(), unhex(hash)?))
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
    /// Whether `path` holds the file of this update, whole.
    fn is_in(&self, path: &Path) -> bool {
        std::fs::read(path).is_ok_and(|bytes| sha256(&[&bytes]) == self.sha256)
    }

    /// Download the update to `dir`, unless it is there. A download that
    /// stopped goes on where it was.
    fn download(&self, base: &str, dir: &Path, proxy: &ProxySettings) -> Result<()> {
        let (path, name) = (dir.join(&self.file), format!("{}.part", self.file));
        let part = dir.join(&name);
        std::fs::create_dir_all(dir)?;
        clean(dir, |n| [LIST, SIGNATURE, &self.file, &name].contains(&n));
        if !self.is_in(&path) {
            // by its version: `latest` may be another one by now
            let url = format!("{base}/download/v{}/{}", self.version, self.file);
            if !self.is_in(&part) {
                download(&url, &part, MAX_FILE, proxy)?;
            }
            if !self.is_in(&part) {
                std::fs::remove_file(&part)?;
                anyhow::bail!("{} is damaged", self.file);
            }
            std::fs::rename(&part, &path)?;
        }
        crate::store::write_over(&dir.join(LIST), &self.list)?;
        crate::store::write_over(&dir.join(SIGNATURE), &self.signature)?;
        ensure!(self.is_in(&path), "{} is gone", self.file);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::identity::Identity;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    /// The files of a site, and the requests it got: `<path> <range>`.
    struct Site {
        url: String,
        asked: Arc<Mutex<Vec<String>>>,
    }

    /// Serves `files` over HTTP, and parts of them.
    fn site(files: HashMap<String, Vec<u8>>) -> Site {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let head: Vec<String> = lines
                    .map(Result::unwrap)
                    .take_while(|l| !l.is_empty())
                    .collect();
                let path = head[0].split(' ').nth(1).unwrap()[1..].to_owned();
                let range = head.iter().find_map(|l| {
                    let l = l.to_lowercase();
                    Some(
                        l.strip_prefix("range: bytes=")?
                            .trim_end_matches('-')
                            .to_owned(),
                    )
                });
                let range = range.unwrap_or_default();
                log.lock().unwrap().push(format!("{path} {range}"));
                let start = range.parse::<usize>().ok();
                let (status, body) = match (files.get(&path), start) {
                    (None, _) => ("404 Not Found".into(), &[][..]),
                    (Some(body), None) => ("200 OK".into(), &body[..]),
                    (Some(body), Some(n)) if n >= body.len() => {
                        ("416 Range Not Satisfiable".into(), &[][..])
                    }
                    (Some(body), Some(n)) => {
                        let (last, len) = (body.len() - 1, body.len());
                        let range = format!("Content-Range: bytes {n}-{last}/{len}");
                        (format!("206 Partial Content\r\n{range}"), &body[n..])
                    }
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                let _ = stream.write_all(body);
            }
        });
        Site { url, asked }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hearth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    const APP: &[u8] = b"the app";

    fn name() -> String {
        format!("hearth-0.2.0{SUFFIX}")
    }

    /// A release `0.2.0` with a file for this system, signed by `key`.
    fn release(key: &Identity) -> HashMap<String, Vec<u8>> {
        let list = format!(
            "{}  hearth-relay-0.9.0{SUFFIX}\n{}  {}\n",
            hex(&[0; 32]),
            hex(&sha256(&[APP])),
            name()
        );
        let signature = key.sign(list.as_bytes()).to_vec();
        HashMap::from([
            ("latest/download/SHA256SUMS.sig".into(), signature),
            ("latest/download/SHA256SUMS".into(), list.into_bytes()),
            (format!("download/v0.2.0/{}", name()), APP.to_vec()),
        ])
    }

    fn look_from(site: &Site, dir: &Path, key: &Identity) -> Result<Option<Found>> {
        look_at(
            &site.url,
            dir,
            &key.public,
            "0.1.0",
            None,
            &ProxySettings::default(),
        )
    }

    #[test]
    fn a_newer_release_is_downloaded_then_ready() {
        let key = Identity::generate();
        let at = site(release(&key));
        for (current, newer) in [("0.1.9", true), ("0.2.0", false), ("0.10.0", false)] {
            let found = check(&at.url, &key.public, current, &ProxySettings::default()).unwrap();
            assert_eq!(found.is_some(), newer, "{current}");
        }
        let dir = folder("ready");
        assert_eq!(ready(&dir, &key.public, "0.1.0"), None);
        let found = look_from(&at, &dir, &key).unwrap();
        assert_eq!(found, Some(Found::Ready("0.2.0".into())));
        let update = ready(&dir, &key.public, "0.1.0").unwrap();
        assert_eq!(update.version, "0.2.0");
        assert_eq!(std::fs::read(dir.join(name())).unwrap(), APP);
        // it is not downloaded twice
        look_from(&at, &dir, &key).unwrap();
        let asked = at.asked.lock().unwrap().clone();
        let app = |a: &&String| a.starts_with("download/");
        assert_eq!(asked.iter().filter(app).count(), 1);
        // once installed, there is nothing to install
        assert_eq!(ready(&dir, &key.public, "0.2.0"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_waits_is_checked_again() {
        let key = Identity::generate();
        let dir = folder("again");
        look_from(&site(release(&key)), &dir, &key).unwrap();
        let ready = |key: &Identity| ready(&dir, &key.public, "0.1.0").is_some();
        assert!(ready(&key));
        assert!(!ready(&Identity::generate()));
        std::fs::write(dir.join(name()), "another app").unwrap();
        assert!(!ready(&key));
        std::fs::write(dir.join(name()), APP).unwrap();
        assert!(ready(&key));
        std::fs::write(dir.join(REFUSED), "0.1.9").unwrap();
        assert!(ready(&key));
        std::fs::write(dir.join(REFUSED), "0.2.0").unwrap();
        assert!(!ready(&key));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_download_goes_on_where_it_stopped() {
        let key = Identity::generate();
        let dir = folder("resume");
        let part = dir.join(format!("{}.part", name()));
        // nothing, the start of the file, all of it, and more than it
        for (left, asked) in [
            ("", vec![""]),
            ("the", vec!["3"]),
            ("the app", vec![]),
            ("the app and more", vec!["16", ""]),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&part, left).unwrap();
            std::fs::write(dir.join("hearth-0.1.5.part"), "old").unwrap();
            let at = site(release(&key));
            look_from(&at, &dir, &key).unwrap();
            assert!(ready(&dir, &key.public, "0.1.0").is_some(), "{left}");
            let app = format!("download/v0.2.0/{} ", name());
            let ranges: Vec<String> = at.asked.lock().unwrap().clone();
            let ranges: Vec<&str> = ranges.iter().filter_map(|a| a.strip_prefix(&app)).collect();
            assert_eq!(ranges, asked, "{left}");
            assert!(!part.exists());
            assert!(!dir.join("hearth-0.1.5.part").exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_update_that_cannot_be_installed_is_told_not_downloaded() {
        let key = Identity::generate();
        let at = site(release(&key));
        let dir = folder("by-hand");
        let look = |obstacle| {
            look_at(
                &at.url,
                &dir,
                &key.public,
                "0.1.0",
                obstacle,
                &ProxySettings::default(),
            )
            .unwrap()
        };
        let by_hand = |why| Some(Found::ByHand("0.2.0".into(), why));
        assert_eq!(look(Some("a package")), by_hand("a package"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(REFUSED), "0.2.0").unwrap();
        assert!(matches!(look(None), Some(Found::ByHand(..))));
        assert_eq!(at.asked.lock().unwrap().len(), 4);
        // the next version has its chance
        std::fs::write(dir.join(REFUSED), "0.1.5").unwrap();
        assert_eq!(look(None), Some(Found::Ready("0.2.0".into())));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_what_the_key_signed_is_accepted() {
        let key = Identity::generate();
        let refused = |files| {
            check(
                &site(files).url,
                &key.public,
                "0.1.0",
                &ProxySettings::default(),
            )
            .unwrap_err()
        };
        assert!(
            refused(release(&Identity::generate()))
                .to_string()
                .contains("not signed")
        );
        let mut changed = release(&key);
        changed.get_mut("latest/download/SHA256SUMS").unwrap()[0] = b'1';
        assert!(refused(changed).to_string().contains("not signed"));
        let mut unsigned = release(&key);
        unsigned.remove("latest/download/SHA256SUMS.sig");
        refused(unsigned);
    }

    #[test]
    fn a_file_over_the_limit_is_refused_not_cut() {
        let at = site(HashMap::from([("ten".into(), vec![b'0'; 10])]));
        let ten = format!("{}/ten", at.url);
        assert_eq!(get(&ten, 10, &ProxySettings::default()).unwrap().len(), 10);
        get(&ten, 9, &ProxySettings::default()).unwrap_err();
        let file = std::env::temp_dir().join(format!("hearth-ten-{}", std::process::id()));
        for (left, max, fits) in [
            ("", 10, true),
            ("", 9, false),
            ("0000", 10, true),
            ("0000", 9, false),
        ] {
            std::fs::write(&file, left).unwrap();
            assert_eq!(
                download(&ten, &file, max, &ProxySettings::default()).is_ok(),
                fits,
                "{left} {max}"
            );
            let len = std::fs::metadata(&file).unwrap().len();
            assert!(len <= max && (!fits || len == 10), "{left} {max}: {len}");
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_damaged_file_is_not_kept() {
        let key = Identity::generate();
        let mut files = release(&key);
        files.insert(
            format!("download/v0.2.0/{}", name()),
            b"another app".to_vec(),
        );
        let dir = folder("damaged");
        let error = look_from(&site(files), &dir, &key).unwrap_err();
        assert!(error.to_string().contains("damaged"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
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
