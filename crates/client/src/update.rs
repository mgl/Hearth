//! Updates of the desktop app, from the releases on GitHub.
//!
//! A release lists its files in `SHA256SUMS`, and signs that list. The app
//! knows the public key from its build (`CLOS_UPDATE_KEY`, see
//! CONTRIBUTING.md): one built without it never looks for updates. Neither GitHub nor
//! the network is trusted, only the key: the version, taken from the names in
//! the signed list, must come after this one in the order of Semantic
//! Versioning, so an old release cannot be passed off as an update. A
//! pre-release takes its own release and those after it; an app whose version
//! cannot be read takes none.
//!
//! An update is downloaded to `updates` in the profile folder while the app
//! runs, with the signed list. The next start checks both again, installs it
//! before the profile is opened (`install`), and starts the new version. One
//! that does not start well gives its place back to the version before it.

pub(crate) mod fetch;
mod install;

pub use install::{Origin, aside, origin, previous};

use crate::api::ProxySettings;
use crate::text::{Text, text};
use anyhow::{Context, Result, ensure};
use clos_crypto::prims::sha256;
use clos_crypto::{IdentityKey, parse_identity, release};
use fetch::{download, get};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where the releases are: `CLOS_UPDATE_URL` at build time, to try an
/// update without publishing one.
const RELEASES: &str = match given(option_env!("CLOS_UPDATE_URL")) {
    Some(url) => url,
    None => "https://github.com/mgl/clos/releases",
};
const KEY: Option<&str> = given(option_env!("CLOS_UPDATE_KEY"));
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
/// The same folder, in an app that leaves the updates to another that runs:
/// see [`leave`].
static ELSEWHERE: OnceLock<PathBuf> = OnceLock::new();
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
    ByHand(String, Text),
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

fn key() -> Option<IdentityKey> {
    KEY.and_then(parse_identity)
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

/// In place of [`start`], when another app of this user already runs, on
/// another of their profiles: that one downloads and installs the updates,
/// as two would write the same files. This one only tells that there is a
/// new version.
pub fn leave(data: &Path) {
    let _ = ELSEWHERE.set(data.join("updates"));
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
    let Some(text) = KEY else { return Ok(None) };
    let (dir, obstacle) = match (DIR.get(), ELSEWHERE.get()) {
        (Some(dir), _) => (dir, install::obstacle()),
        (None, Some(dir)) => (dir, Some(elsewhere())),
        (None, None) => return Ok(None),
    };
    let key = parse_identity(text).context("CLOS_UPDATE_KEY")?;
    look_at(RELEASES, dir, &key, VERSION, obstacle, proxy)
}

/// Why an app that left the updates to another does not install one.
fn elsewhere() -> Text {
    text!("The profile that you opened first installs it.")
}

fn look_at(
    base: &str,
    dir: &Path,
    key: &IdentityKey,
    current: &str,
    obstacle: Option<Text>,
    proxy: &ProxySettings,
) -> Result<Option<Found>> {
    let Some(update) = check(base, key, current, proxy)? else {
        return Ok(None);
    };
    let obstacle = obstacle.or_else(|| {
        let failed = refused(dir).as_ref() == Some(&update.version);
        failed.then(|| text!("It could not be installed on this computer."))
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
    key: &IdentityKey,
    current: &str,
    proxy: &ProxySettings,
) -> Result<Option<Update>> {
    let latest = format!("{base}/latest/download");
    let list = get(&format!("{latest}/{LIST}"), MAX_LIST, proxy)?;
    let signature = format!("{latest}/{SIGNATURE}");
    let signature = get(&signature, release::MAX_SIGNATURE as u64, proxy)?;
    let update = signed(list, signature, key)?;
    Ok(newer(&update.version, current).then_some(update))
}

/// The update in `list`, once the signature is checked.
fn signed(list: Vec<u8>, signature: Vec<u8>, key: &IdentityKey) -> Result<Update> {
    release::verify(key, &list, &signature)
        .map_err(|_| anyhow::anyhow!("the list of files is not signed by Clos"))?;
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
fn ready(dir: &Path, key: &IdentityKey, current: &str) -> Option<Update> {
    let read = |name| std::fs::read(dir.join(name)).ok();
    let update = signed(read(LIST)?, read(SIGNATURE)?, key).ok()?;
    let newer = newer(&update.version, current);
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
        let v = file.strip_prefix("clos-")?.strip_suffix(suffix)?;
        version(v)?;
        Some((v.into(), file.into(), unhex(hash)?))
    })
}

/// `X.Y.Z`: pre-releases are never the latest release.
fn version(v: &str) -> Option<[u32; 3]> {
    // digits only: no sign
    let number = |n: &str| {
        let digits = n.bytes().all(|b| b.is_ascii_digit());
        n.parse().ok().filter(|_| digits)
    };
    let parts: Vec<u32> = v.split('.').map(number).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// A version of the app itself, which may be a pre-release (`1.2.0-rc.1`),
/// in the order of Semantic Versioning: a pre-release comes before its
/// release, and after every release before that one.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    release: [u32; 3],
    stage: Stage,
}

/// The part after `-`, identifier by identifier.
#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Before(Vec<Part>),
    Release,
}

/// Numbers come before words, and compare as numbers.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

impl Ord for Stage {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        match (self, other) {
            (Self::Release, Self::Release) => Equal,
            (Self::Release, Self::Before(_)) => Greater,
            (Self::Before(_), Self::Release) => Less,
            // a longer one comes after the one it starts with
            (Self::Before(a), Self::Before(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Stage {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Version {
    /// What comes after `+` says nothing of the order.
    fn parse(v: &str) -> Option<Self> {
        let v = v.split_once('+').map_or(v, |(v, _)| v);
        let (release, stage) = match v.split_once('-') {
            Some((release, stage)) => (release, Stage::Before(parts(stage)?)),
            None => (v, Stage::Release),
        };
        let release = version(release)?;
        Some(Self { release, stage })
    }
}

fn parts(stage: &str) -> Option<Vec<Part>> {
    let part = |p: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if p.is_empty() || !p.chars().all(plain) {
            return None;
        }
        // no sign passes the test above
        Some(match p.parse() {
            Ok(n) => Part::Number(n),
            Err(_) => Part::Word(p.into()),
        })
    };
    stage.split('.').map(part).collect()
}

/// Whether the release `release` comes after the app `current`. An app whose
/// own version cannot be read takes no update: nothing would say that it is
/// not a step back.
fn newer(release: &str, current: &str) -> bool {
    let Some(current) = Version::parse(current) else {
        tracing::warn!("no update: the version of this app, {current}, cannot be read");
        return false;
    };
    Version::parse(release).is_some_and(|release| release > current)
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
    use clos_proto::hex;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    /// A key that signs releases, `public` as the app has it.
    struct Key {
        text: (String, String),
        public: IdentityKey,
    }

    impl Key {
        fn generate() -> Self {
            let text = release::generate();
            let public = parse_identity(&text.1).unwrap();
            Self { text, public }
        }
    }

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

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    const APP: &[u8] = b"the app";

    fn name() -> String {
        format!("clos-0.2.0{SUFFIX}")
    }

    /// A release `0.2.0` with a file for this system, signed by `key`.
    fn release(key: &Key) -> HashMap<String, Vec<u8>> {
        let list = format!(
            "{}  clos-relay-0.9.0{SUFFIX}\n{}  {}\n",
            hex(&[0; 32]),
            hex(&sha256(&[APP])),
            name()
        );
        let signature = release::sign(&key.text.0, &key.text.1, list.as_bytes()).unwrap();
        HashMap::from([
            ("latest/download/SHA256SUMS.sig".into(), signature),
            ("latest/download/SHA256SUMS".into(), list.into_bytes()),
            (format!("download/v0.2.0/{}", name()), APP.to_vec()),
        ])
    }

    fn look_from(site: &Site, dir: &Path, key: &Key) -> Result<Option<Found>> {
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
        let key = Key::generate();
        let at = site(release(&key));
        let versions = [
            ("0.1.9", true),
            ("0.2.0", false),
            ("0.10.0", false),
            // a pre-release takes its release, and none from before
            ("0.2.0-rc.1", true),
            ("0.2.1-rc.1", false),
            ("1.0.0-rc.1", false),
            ("a build of mine", false),
        ];
        for (current, newer) in versions {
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
        let key = Key::generate();
        let dir = folder("again");
        look_from(&site(release(&key)), &dir, &key).unwrap();
        let ready = |key: &Key| ready(&dir, &key.public, "0.1.0").is_some();
        assert!(ready(&key));
        assert!(!ready(&Key::generate()));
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
        let key = Key::generate();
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
            std::fs::write(dir.join("clos-0.1.5.part"), "old").unwrap();
            let at = site(release(&key));
            look_from(&at, &dir, &key).unwrap();
            assert!(ready(&dir, &key.public, "0.1.0").is_some(), "{left}");
            let app = format!("download/v0.2.0/{} ", name());
            let ranges: Vec<String> = at.asked.lock().unwrap().clone();
            let ranges: Vec<&str> = ranges.iter().filter_map(|a| a.strip_prefix(&app)).collect();
            assert_eq!(ranges, asked, "{left}");
            assert!(!part.exists());
            assert!(!dir.join("clos-0.1.5.part").exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_update_that_cannot_be_installed_is_told_not_downloaded() {
        let key = Key::generate();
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
        let package = Text::from("a package".to_string());
        let by_hand = |why| Some(Found::ByHand("0.2.0".into(), why));
        assert_eq!(look(Some(package.clone())), by_hand(package));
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
        let key = Key::generate();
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
            refused(release(&Key::generate()))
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
        let file = std::env::temp_dir().join(format!("clos-ten-{}", std::process::id()));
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
        let key = Key::generate();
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
    fn versions_are_in_the_order_of_semantic_versioning() {
        let order = [
            "0.9.9",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1-0",
            "1.0.1",
            "1.1.0-rc.1",
            "1.1.0",
            "2.0.0",
        ];
        let read = |v: &str| Version::parse(v).unwrap_or_else(|| panic!("{v}"));
        for (i, a) in order.iter().enumerate() {
            for (j, b) in order.iter().enumerate() {
                assert_eq!(read(a).cmp(&read(b)), i.cmp(&j), "{a} {b}");
                assert_eq!(newer(a, b), i > j, "{a} {b}");
                let (a, b) = (read(a).stage, read(b).stage);
                assert_eq!(a.partial_cmp(&b), Some(a.cmp(&b)));
            }
        }
        assert_eq!(read("1.0.0+linux"), read("1.0.0"));
        assert_eq!(read("1.0.0-rc.1+linux"), read("1.0.0-rc.1"));
        let unread = [
            "",
            "1.2",
            "v1.2.3",
            "1.2.3-",
            "1.2.3-rc..1",
            "1.2.3-rc_1",
            "1.2.3-é",
            "1.2.+3",
        ];
        for v in unread {
            assert_eq!(Version::parse(v), None, "{v}");
            // neither as a release nor as this app
            assert!(!newer(v, "0.0.1") && !newer("9.9.9", v), "{v}");
        }
    }

    #[test]
    fn an_update_that_waits_is_for_a_version_before_it() {
        let key = Key::generate();
        let at = site(release(&key));
        let dir = folder("waits");
        assert_eq!(
            look_from(&at, &dir, &key).unwrap(),
            Some(Found::Ready("0.2.0".into()))
        );
        for (current, taken) in [
            ("0.1.0", true),
            ("0.2.0-rc.3", true),
            ("0.2.0", false),
            ("0.3.0-rc.1", false),
            ("unknown", false),
        ] {
            let waits = ready(&dir, &key.public, current);
            assert_eq!(waits.is_some(), taken, "{current}");
        }
    }

    #[test]
    fn lists_are_read_strictly() {
        assert_eq!(version("1.20.3"), Some([1, 20, 3]));
        for v in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.3-rc.1",
            "relay-1.2.3",
            "+1.2.3",
            "1..3",
        ] {
            assert_eq!(version(v), None, "{v}");
        }
        assert_eq!(unhex(&hex(&[0xa5; 32])), Some([0xa5; 32]));
        for s in ["", "a5", &"a".repeat(65), &"g".repeat(64)] {
            assert_eq!(unhex(s), None, "{s}");
        }
        assert_eq!(find("no list", SUFFIX), None);
    }
}
