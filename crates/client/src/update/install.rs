//! Puts an update in the place of the running app, and the version before it
//! back if the new one does not start.
//!
//! `trial` holds `<from> <to> <starts>` from just before the app is replaced
//! until the new one has worked for a moment ([`keep`]). The copy of the app
//! it replaced is beside the app ([`previous`]), not in that folder: it may be
//! run again, so only who can change the app may change it. Whatever stops
//! this, the app is the old one or the new one: the last step is one rename
//! (on Windows, the installer's).

use super::{REFUSED, Update, VERSION, clean, ready};
use crate::environment;
use crate::store::write_over;
use crate::text::{Text, text};
use anyhow::{Context, Result, ensure};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const TRIAL: &str = "trial";
pub const PREVIOUS: &str = "previous";
/// The starts a new version has to work once.
const STARTS: u32 = 2;

#[derive(Debug, PartialEq, Eq)]
struct Trial {
    from: String,
    to: String,
    starts: u32,
}

impl Trial {
    fn read(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(TRIAL)).ok()?;
        let mut words = text.split(' ').map(str::to_owned);
        Some(Self {
            from: words.next()?,
            to: words.next()?,
            starts: words.next()?.parse().ok()?,
        })
    }

    fn write(&self, dir: &Path) -> Result<()> {
        let text = format!("{} {} {}", self.from, self.to, self.starts);
        Ok(write_over(&dir.join(TRIAL), text.as_bytes())?)
    }
}

/// What a start does about the update tried last.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// None is under way.
    Nothing,
    /// The app is the new one, on its way to work.
    Trying,
    /// The new one did not work: put the old one back.
    GoBack,
}

/// Judges the trial in `dir`, and counts this start.
fn judge(dir: &Path, current: &str) -> Result<Verdict> {
    let Some(mut trial) = Trial::read(dir) else {
        return Ok(Verdict::Nothing);
    };
    if trial.to != current {
        // still the old one (or one the user installed since)
        if trial.from == current {
            write_over(&dir.join(REFUSED), trial.to.as_bytes())?;
        }
        keep(dir);
        return Ok(Verdict::Nothing);
    }
    if trial.starts >= STARTS {
        write_over(&dir.join(REFUSED), trial.to.as_bytes())?;
        return Ok(Verdict::GoBack);
    }
    trial.starts += 1;
    trial.write(dir)?;
    Ok(Verdict::Trying)
}

/// See [`super::start`].
pub fn start(dir: &Path, key: &clos_crypto::IdentityKey, install_now: bool) -> Result<bool> {
    match judge(dir, VERSION)? {
        Verdict::Trying => return Ok(false),
        Verdict::GoBack => {
            let place = place();
            let back = place.and_then(|p| restore(&previous(&p), &p).and_then(|()| run(&p)));
            keep(dir);
            back.context("the version before this one could not be put back")?;
            return Ok(true);
        }
        // what an update that stopped halfway left beside the app
        Verdict::Nothing => place().iter().for_each(|p| remove(&aside(p))),
    }
    let Some(update) = ready(dir, key, VERSION) else {
        // the update installed last: nothing else is whole here
        clean(dir, |name| name.ends_with(".part"));
        return Ok(false);
    };
    if !install_now || obstacle().is_some() {
        return Ok(false);
    }
    install(dir, &update)?;
    Ok(true)
}

/// Replace the app by `update`, and start it once this one has quit. The
/// next start finds out whether it worked. After an error, the app is as it
/// was, and does not try this version again.
pub fn install(dir: &Path, update: &Update) -> Result<()> {
    let done = replace(dir, update, &place()?);
    if done.is_err() {
        write_over(&dir.join(REFUSED), update.version.as_bytes())?;
        keep(dir);
    }
    done
}

fn replace(dir: &Path, update: &Update, place: &Path) -> Result<()> {
    let previous = previous(place);
    remove(&previous);
    copy(place, &previous)?;
    let trial = Trial {
        from: VERSION.into(),
        to: update.version.clone(),
        starts: 0,
    };
    trial.write(dir)?;
    let file = dir.join(&update.file);
    if cfg!(windows) {
        // it closes the app if it is still there, and starts the new one,
        // which finds the passphrase where this one did
        environment::app(file)
            .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=yes"])
            .spawn()?;
        return Ok(());
    }
    if cfg!(target_os = "macos") {
        replace_app(&file, place)?;
    } else {
        unpack_over(&file, &dir.join("unpacked"), place)?;
    }
    run(place)
}

/// The app works, or there is nothing to try any more: forget the one before.
pub fn keep(dir: &Path) {
    if dir.join(TRIAL).exists() {
        remove(&dir.join(TRIAL));
        // (where older versions kept it)
        remove(&dir.join(PREVIOUS));
        if let Ok(place) = place() {
            remove(&previous(&place));
            remove(&aside(&place));
        }
    }
}

/// What is replaced: `Clos.app` on macOS, the program elsewhere.
fn place() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(target_os = "macos") {
        // Clos.app/Contents/MacOS/clos
        let app = exe.ancestors().nth(3).context("not in Clos.app")?;
        ensure!(
            app.extension() == Some(OsStr::new("app")),
            "not in Clos.app"
        );
        return Ok(app.into());
    }
    Ok(exe)
}

/// How this app came to be where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Our installer or script put it there, or the user did on macOS: this
    /// user can replace it, and remove it: `Clos.app` on macOS, the program
    /// elsewhere.
    Own(PathBuf),
    /// A package of the system did, which only the system removes.
    Package,
    /// Someone built it, or copied the program there.
    Copy,
}

pub fn origin() -> Origin {
    place().map_or(Origin::Copy, origin_of)
}

fn origin_of(place: PathBuf) -> Origin {
    let own = if cfg!(windows) {
        // the installer's own folder
        place.with_file_name("unins000.exe").exists()
    } else if cfg!(target_os = "macos") {
        // from the archive or the disk image, macOS runs a copy elsewhere
        writable(&place)
    } else {
        ours(&place)
    };
    match own {
        true => Origin::Own(place),
        false if cfg!(target_os = "linux") && place.starts_with("/usr/bin") => Origin::Package,
        false => Origin::Copy,
    }
}

/// Why this app cannot install an update itself, in words for the user.
pub fn obstacle() -> Option<Text> {
    match origin() {
        Origin::Own(_) => None,
        Origin::Copy if cfg!(target_os = "macos") && place().is_ok() => Some(text!(
            "Move Clos to the Applications folder: it can then update itself."
        )),
        _ => Some(text!("Install it as you installed Clos.")),
    }
}

/// Whether the script of the archive put the Linux app at `place`, where this
/// user can do it again.
fn ours(place: &Path) -> bool {
    place.ends_with("bin/clos") && !place.starts_with("/usr/bin") && writable(place)
}

/// Whether files can be made beside `place`.
fn writable(place: &Path) -> bool {
    let test = place.with_file_name(format!(".clos-{}", std::process::id()));
    let made = std::fs::write(&test, "").is_ok();
    remove(&test);
    made
}

/// Where the copy of the app that an update replaces is kept, to put it back
/// if the new one does not start: beside it, where whoever could write can
/// change the app as well. The folder of updates is in the profile, which
/// more programs may write to.
pub fn previous(place: &Path) -> PathBuf {
    place.with_extension("previous")
}

/// Where the replaced app goes, beside it: a rename does not cross disks.
pub fn aside(place: &Path) -> PathBuf {
    place.with_extension("update")
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_dir_all(path);
}

/// Copy an app, whole or not at all as far as `to` tells.
fn copy(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        return tool("/usr/bin/ditto", [from.as_os_str(), to.as_os_str()]);
    }
    std::fs::copy(from, to)?;
    // (Windows flushes only what is open for writing)
    Ok(std::fs::OpenOptions::new()
        .write(true)
        .open(to)?
        .sync_all()?)
}

/// Put the copy `previous` back in the place of the app.
fn restore(previous: &Path, place: &Path) -> Result<()> {
    ensure!(previous.exists(), "it is gone");
    let aside = aside(place);
    remove(&aside);
    if previous.is_dir() {
        std::fs::create_dir(&aside)?;
        let new = aside.join("new");
        copy(previous, &new)?;
        return swap(&new, place);
    }
    if cfg!(windows) {
        // a running program can be moved, not replaced
        std::fs::rename(place, &aside)?;
        return copy(previous, place).inspect_err(|_| {
            remove(place);
            let _ = std::fs::rename(&aside, place);
        });
    }
    copy(previous, &aside)?;
    Ok(std::fs::rename(&aside, place)?)
}

/// Install the archive `file` of the Linux app with its own script, which
/// also knows where the icons and the desktop entry go.
fn unpack_over(file: &Path, work: &Path, place: &Path) -> Result<()> {
    // <prefix>/bin/clos
    let prefix = place.ancestors().nth(2).context("not in a prefix")?;
    remove(work);
    std::fs::create_dir(work)?;
    let args = ["-xzf".as_ref(), file.as_os_str(), "-C".as_ref()];
    tool("tar", args.into_iter().chain([work.as_os_str()]))?;
    // one folder, named after the version
    let mut entries = std::fs::read_dir(work)?;
    let folder = entries.next().context("the archive is empty")??.path();
    let done = helper("/bin/sh")
        .arg(folder.join("install.sh"))
        .env("PREFIX", prefix)
        .status()?;
    remove(work);
    ensure!(done.success(), "install.sh: {done}");
    Ok(())
}

/// Put the app of the archive `zip` in the place of `app`, or leave it as it
/// was.
fn replace_app(zip: &Path, app: &Path) -> Result<()> {
    let name = app.file_name().context("not in Clos.app")?;
    let work = aside(app);
    remove(&work);
    let unzip = ["-x".as_ref(), "-k".as_ref(), zip.as_os_str()];
    let done = tool(
        "/usr/bin/ditto",
        unzip.into_iter().chain([work.as_os_str()]),
    )
    // the user may have given the app another name
    .and_then(|()| {
        let named = work.join(name);
        let new = if named.exists() {
            named
        } else {
            work.join("Clos.app")
        };
        swap(&new, app)
    });
    remove(&work);
    done
}

/// Exchange the folders `new` and `app` in one step, so that a crash leaves
/// one or the other.
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "a system call without a safe version")]
fn swap(new: &Path, app: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    ensure!(new.is_dir(), "no app in the update");
    let path = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (from, to) = (path(new)?, path(app)?);
    // SAFETY: both are C strings that outlive the call; sync takes nothing
    let done = unsafe {
        // what is new must be on the disk before the old one is given up
        libc::sync();
        libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP)
    };
    ensure!(done == 0, "{}", std::io::Error::last_os_error());
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn swap(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("only on macOS")
}

/// A program that helps to install. It does not get the passphrase that the
/// environment may hold, should the app not have taken it out
/// ([`environment::take_passphrase`]); what starts the app again does
/// ([`environment::app`]), or the app would ask for it.
fn helper(program: &str) -> Command {
    let mut helper = Command::new(program);
    helper.env_remove("CLOS_PASSPHRASE");
    helper
}

fn tool(name: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<()> {
    let done = helper(name).args(args).status().context(name.to_owned())?;
    ensure!(done.success(), "{name}: {done}");
    Ok(())
}

/// Start the app as it is, once this one is gone.
pub fn again() -> Result<()> {
    run(&place()?)
}

/// Start the app at `place` once this one is gone: one runs per profile.
fn run(place: &Path) -> Result<()> {
    if cfg!(windows) {
        environment::app(place).spawn()?;
        return Ok(());
    }
    let open = if cfg!(target_os = "macos") {
        "open"
    } else {
        "exec"
    };
    let wait = format!("while kill -0 $1 2>/dev/null; do sleep 0.1; done; {open} \"$2\"");
    environment::app("/bin/sh")
        .args(["-c", &wait, "sh", &std::process::id().to_string()])
        .arg(place)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_helps_to_install_does_not_get_the_passphrase() {
        let helper = helper("tar");
        assert_eq!(helper.get_program(), "tar");
        let envs: Vec<_> = helper.get_envs().collect();
        assert_eq!(envs, [("CLOS_PASSPHRASE".as_ref(), None)]);
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clos-install-{name}-{}", std::process::id()));
        remove(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn trial(dir: &Path, starts: u32) {
        let (from, to) = ("0.1.0".into(), "0.2.0".into());
        Trial { from, to, starts }.write(dir).unwrap();
        std::fs::write(dir.join(PREVIOUS), "old").unwrap();
    }

    #[test]
    fn the_app_to_go_back_to_is_kept_beside_the_app() {
        for (app, kept) in [
            (
                "/home/a/.local/bin/clos",
                "/home/a/.local/bin/clos.previous",
            ),
            ("C:/Clos/clos.exe", "C:/Clos/clos.previous"),
            ("/Applications/Clos.app", "/Applications/Clos.previous"),
        ] {
            assert_eq!(previous(Path::new(app)), Path::new(kept));
        }
    }

    #[test]
    fn a_start_without_an_update_clears_what_is_left() {
        let dir = folder("clear");
        for name in ["clos-0.0.1.exe", "clos-9.0.0.exe.part", REFUSED] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        assert!(!start(&dir, &[0; 32], true).unwrap());
        assert!(!dir.join("clos-0.0.1.exe").exists());
        assert!(dir.join("clos-9.0.0.exe.part").exists());
        assert!(dir.join(REFUSED).exists());
        remove(&dir);
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn a_version_that_never_works_gives_its_place_back() {
        let dir = folder("judge");
        assert_eq!(judge(&dir, "0.2.0").unwrap(), Verdict::Nothing);
        trial(&dir, 0);
        for _ in 0..STARTS {
            assert_eq!(judge(&dir, "0.2.0").unwrap(), Verdict::Trying);
        }
        assert_eq!(judge(&dir, "0.2.0").unwrap(), Verdict::GoBack);
        assert_eq!(read(&dir.join(REFUSED)), "0.2.0");
        assert_eq!(read(&dir.join(PREVIOUS)), "old");
        remove(&dir);
    }

    #[test]
    fn a_version_that_works_keeps_its_place() {
        let dir = folder("keep");
        trial(&dir, 0);
        std::fs::write(dir.join("SHA256SUMS"), "").unwrap();
        assert_eq!(judge(&dir, "0.2.0").unwrap(), Verdict::Trying);
        keep(&dir);
        assert!(!dir.join(TRIAL).exists());
        assert!(!dir.join(PREVIOUS).exists());
        for _ in 0..5 {
            assert_eq!(judge(&dir, "0.2.0").unwrap(), Verdict::Nothing);
        }
        // the next update may be there already
        assert!(dir.join("SHA256SUMS").exists());
        remove(&dir);
    }

    #[test]
    fn an_update_that_did_not_install_is_not_tried_again() {
        let dir = folder("still-old");
        trial(&dir, 0);
        assert_eq!(judge(&dir, "0.1.0").unwrap(), Verdict::Nothing);
        assert_eq!(read(&dir.join(REFUSED)), "0.2.0");
        assert!(!dir.join(TRIAL).exists());
        // the user installed another version meanwhile
        remove(&dir.join(REFUSED));
        trial(&dir, 1);
        assert_eq!(judge(&dir, "0.3.0").unwrap(), Verdict::Nothing);
        assert!(!dir.join(REFUSED).exists());
        assert!(!dir.join(TRIAL).exists());
        remove(&dir);
    }

    #[test]
    fn the_program_before_is_put_back() {
        let dir = folder("restore");
        let (app, previous) = (dir.join("clos"), dir.join(PREVIOUS));
        std::fs::write(&app, "new").unwrap();
        restore(&previous, &app).unwrap_err();
        assert_eq!(read(&app), "new");
        std::fs::write(&previous, "old").unwrap();
        restore(&previous, &app).unwrap();
        assert_eq!(read(&app), "old");
        assert_eq!(aside(&app).exists(), cfg!(windows));
        remove(&dir);
    }

    #[test]
    fn only_a_folder_one_can_write_to_is_writable() {
        let dir = folder("writable");
        assert!(writable(&dir.join("clos")));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(!writable(&dir.join("missing/clos")));
        let bin = dir.join("bin");
        assert!(!ours(&bin.join("clos")));
        std::fs::create_dir(&bin).unwrap();
        assert!(ours(&bin.join("clos")));
        assert!(!ours(&bin.join("other")));
        assert!(!ours(&dir.join("clos")));
        assert!(!ours(Path::new("/usr/bin/clos")));
        // the program of the tests is in no place an update could go
        assert!(obstacle().is_some());
        assert_eq!(origin(), Origin::Copy);
        remove(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_app_knows_who_put_it_there() {
        let dir = folder("origin");
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let place = bin.join("clos");
        assert_eq!(origin_of(place.clone()), Origin::Own(place));
        assert_eq!(origin_of(dir.join("clos")), Origin::Copy);
        assert_eq!(origin_of("/usr/bin/clos".into()), Origin::Package);
        assert_eq!(
            origin_of("/usr/local/bin/missing/bin/clos".into()),
            Origin::Copy
        );
        remove(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_archive_is_installed_or_nothing_changes() {
        let dir = folder("archive");
        let (new, prefix) = (dir.join("clos-0.2.0"), dir.join("prefix"));
        let (app, work) = (prefix.join("bin/clos"), dir.join("work"));
        std::fs::create_dir_all(new.join("share/icons")).unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::write(new.join("clos"), "new").unwrap();
        std::fs::write(new.join("share/icons/icon"), "icon").unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/install.sh");
        std::fs::copy(script, new.join("install.sh")).unwrap();
        std::fs::write(&app, "old").unwrap();
        let file = dir.join("update.tar.gz");
        std::fs::write(&file, "not an archive").unwrap();
        unpack_over(&file, &work, &app).unwrap_err();
        assert_eq!(read(&app), "old");
        let pack = [
            "-czf".as_ref(),
            file.as_os_str(),
            "-C".as_ref(),
            dir.as_os_str(),
        ];
        tool("tar", pack.into_iter().chain(["clos-0.2.0".as_ref()])).unwrap();
        unpack_over(&file, &work, &app).unwrap();
        assert_eq!(read(&app), "new");
        assert_eq!(read(&prefix.join("share/icons/icon")), "icon");
        assert_eq!(std::fs::read_dir(prefix.join("bin")).unwrap().count(), 1);
        assert!(!work.exists());
        remove(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_app_is_replaced_or_left_as_it_was() {
        let dir = folder("app");
        let (app, new) = (dir.join("Clos.app"), dir.join("new/Clos.app"));
        for (app, version) in [(&app, "old"), (&new, "new")] {
            std::fs::create_dir_all(app).unwrap();
            std::fs::write(app.join("version"), version).unwrap();
        }
        let zip = dir.join("update.zip");
        std::fs::write(&zip, "not an archive").unwrap();
        replace_app(&zip, &app).unwrap_err();
        assert_eq!(read(&app.join("version")), "old");
        tool(
            "/usr/bin/ditto",
            [
                "-c".as_ref(),
                "-k".as_ref(),
                "--keepParent".as_ref(),
                new.as_os_str(),
                zip.as_os_str(),
            ],
        )
        .unwrap();
        let previous = dir.join(PREVIOUS);
        copy(&app, &previous).unwrap();
        replace_app(&zip, &app).unwrap();
        assert_eq!(read(&app.join("version")), "new");
        assert!(!aside(&app).exists());
        restore(&previous, &app).unwrap();
        assert_eq!(read(&app.join("version")), "old");
        // under another name
        let renamed = dir.join("Chat.app");
        std::fs::rename(&app, &renamed).unwrap();
        replace_app(&zip, &renamed).unwrap();
        assert_eq!(read(&renamed.join("version")), "new");
        remove(&dir);
    }
}
