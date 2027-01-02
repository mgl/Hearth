//! Taking Clos off this computer: the program, what it added to the system,
//! and what it keeps beside the profile. The profile stays unless the user
//! asks otherwise: nobody can give it back.
//!
//! Nothing here touches a backup: those are files of the user, wherever they
//! put them.

use anyhow::{Context, Result, ensure};
use clos_client::desks::Desks;
use clos_client::update::{self, Origin};
use clos_client::{instance, logs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Asks the app to uninstall itself: alone, in a dialog that speaks of
/// backups first; with `=keep` or `=erase` (the profile), without a window.
pub const ARGUMENT: &str = "--uninstall";
/// Asks the app that runs to save and quit.
pub const QUIT: &str = "--quit";

/// How long the app that runs may take to quit.
const QUITS_WITHIN: Duration = Duration::from_secs(15);

/// What [`ARGUMENT`] asks for: nothing is to ask in the app, or whether to
/// erase the profile.
pub fn asked(argument: &str) -> Option<Option<bool>> {
    match argument.strip_prefix(ARGUMENT)? {
        "" => Some(None),
        "=keep" => Some(Some(false)),
        "=erase" => Some(Some(true)),
        _ => None,
    }
}

/// What [`run`] leaves for the user to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// The package, with this command.
    Package(&'static str),
    /// The program, which someone put there.
    Program(PathBuf),
}

pub fn left() -> Left {
    match update::origin() {
        Origin::Own(_) => Left::Nothing,
        Origin::Package => Left::Package(package_command(Path::new("/var/lib/dpkg/info"))),
        Origin::Copy => Left::Program(std::env::current_exe().unwrap_or_default()),
    }
}

/// Debian and the like list the files of each package there.
fn package_command(dpkg: &Path) -> &'static str {
    match dpkg.join("clos.list").exists() {
        true => "sudo apt remove clos",
        false => "sudo dnf remove clos",
    }
}

/// Have the apps that run quit, one for each open profile, but for the one
/// of the profile `but`, which asks. Returns whether no other runs any more.
pub fn quit(all: &Desks, but: Option<&str>) -> bool {
    let others = all
        .list()
        .into_iter()
        .filter(|d| Some(d.id.as_str()) != but);
    let running: Vec<_> = others.map(|d| all.path(&d.id)).collect();
    // all at once, then wait for each
    for data in running.iter().filter(|d| instance::runs(d)) {
        instance::forward(data, QUIT);
    }
    let end = Instant::now() + QUITS_WITHIN;
    while running.iter().any(|d| instance::runs(d)) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Uninstall Clos, whose profiles are all closed. The process must then end:
/// the program may be gone. After an error, what could not be removed is
/// still there, and the program too if the profiles are.
pub fn run(all: &Desks, erase: bool) -> Result<()> {
    logs::stop();
    let system = System::here();
    // the first last: its folder holds the others
    for desk in all.list().iter().rev() {
        remove_data(&all.path(&desk.id), erase)?;
    }
    if let Err(e) = crate::autostart::set(false) {
        tracing::warn!("could not stop starting at login: {e:#}");
    }
    let Origin::Own(place) = update::origin() else {
        return Ok(());
    };
    match system.os {
        Os::Windows => uninstaller(&place, erase),
        _ => system.remove_program(&place),
    }
}

/// The profile folder: all of it, or only what is not the profile.
fn remove_data(data: &Path, erase: bool) -> Result<()> {
    let told = || format!("could not delete {}", data.display());
    if erase {
        return remove(data).with_context(told);
    }
    for name in ["updates", "logs", "unpacked", "instance", "updater"] {
        remove(&data.join(name)).with_context(told)?;
    }
    Ok(())
}

/// A file or a folder, which may not be there.
fn remove(path: &Path) -> std::io::Result<()> {
    let removed = match path.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The installer of Windows removes what it put there, once this app has
/// quit. It asks nothing: the answer is given.
fn uninstaller(place: &Path, erase: bool) -> Result<()> {
    let profile = match erase {
        true => "/PROFILE=erase",
        false => "/PROFILE=keep",
    };
    std::process::Command::new(place.with_file_name("unins000.exe"))
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", profile])
        .env_remove("CLOS_PASSPHRASE")
        .spawn()
        .context("the uninstaller")?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Linux,
    Mac,
    Windows,
}

/// Where the system keeps what the app added to it.
struct System {
    os: Os,
    home: Option<PathBuf>,
    /// `~/.config`, or what stands for it.
    config: Option<PathBuf>,
}

impl System {
    fn here() -> Self {
        let os = if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        };
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let config = config.filter(|c| c.is_absolute());
        Self {
            os,
            config: config.or_else(|| Some(home.as_ref()?.join(".config"))),
            home,
        }
    }

    /// What is removed with the program at `place`: what `install.sh` put
    /// there on Linux, and what macOS keeps about an app.
    fn program(&self, place: &Path) -> Vec<PathBuf> {
        let mut all = vec![
            place.to_path_buf(),
            update::previous(place),
            update::aside(place),
        ];
        match self.os {
            Os::Linux => {
                all.push(place.with_file_name(".clos.new"));
                // <prefix>/bin/clos
                if let Some(share) = place.ancestors().nth(2).map(|p| p.join("share")) {
                    all.extend([
                        share.join("applications/app.clos.Clos.desktop"),
                        share.join("icons/hicolor/scalable/apps/app.clos.Clos.svg"),
                        share.join("icons/hicolor/1024x1024/apps/app.clos.Clos.png"),
                    ]);
                }
            }
            Os::Mac => {
                let library = self.home.iter().map(|h| h.join("Library"));
                all.extend(library.flat_map(|l| {
                    [
                        l.join("Caches/app.clos.desktop"),
                        l.join("HTTPStorages/app.clos.desktop"),
                        l.join("Preferences/app.clos.desktop.plist"),
                        l.join("Saved Application State/app.clos.desktop.savedState"),
                    ]
                }));
            }
            Os::Windows => {}
        }
        all
    }

    /// Remove the program and what came with it. All of it is tried, and the
    /// first error told.
    fn remove_program(&self, place: &Path) -> Result<()> {
        let mut failed = Ok(());
        for path in self.program(place) {
            let removed =
                remove(&path).with_context(|| format!("could not delete {}", path.display()));
            failed = failed.and(removed);
        }
        if self.os == Os::Linux {
            if let Some(list) = self.config.as_ref().map(|c| c.join("mimeapps.list")) {
                let forgotten = forget_links(&list).context("mimeapps.list");
                failed = failed.and(forgotten);
            }
            // the desktop no longer lists it; not every system has the tool
            if let Some(share) = place
                .ancestors()
                .nth(2)
                .map(|p| p.join("share/applications"))
            {
                let _ = std::process::Command::new("update-desktop-database")
                    .arg(share)
                    .env_remove("CLOS_PASSPHRASE")
                    .status();
            }
        }
        failed
    }
}

/// `clos://` links no longer open the app: take it out of the user's choices
/// of applications, where the install script wrote it.
fn forget_links(list: &Path) -> Result<()> {
    let text = match std::fs::read_to_string(list) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let Some(without) = without_links(&text) else {
        return Ok(());
    };
    // beside it, then in its place: it is whole, whatever stops this
    let new = list.with_extension("list.clos");
    std::fs::write(&new, without)?;
    ensure!(std::fs::rename(&new, list).is_ok(), "could not replace it");
    Ok(())
}

/// The list without the app, if it was there.
fn without_links(list: &str) -> Option<String> {
    const KEY: &str = "x-scheme-handler/clos=";
    const APP: &str = "app.clos.Clos.desktop";
    let mut changed = false;
    let mut lines = Vec::new();
    for line in list.lines() {
        let Some(apps) = line.trim().strip_prefix(KEY) else {
            lines.push(line.to_string());
            continue;
        };
        let others: Vec<_> = apps
            .split(';')
            .filter(|a| !a.is_empty() && *a != APP)
            .collect();
        changed |= others.len() < apps.split(';').filter(|a| !a.is_empty()).count();
        if !others.is_empty() {
            let end = if apps.ends_with(';') { ";" } else { "" };
            lines.push(format!("{KEY}{}{end}", others.join(";")));
        }
    }
    changed.then(|| lines.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let name = format!("clos-uninstall-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make(file: &Path) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "x").unwrap();
    }

    /// What is under `dir`, files only.
    fn files(dir: &Path) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, all: &mut Vec<String>) {
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                match f.path().is_dir() {
                    true => walk(&f.path(), root, all),
                    false => {
                        let path = f.path();
                        let path = path.strip_prefix(root).unwrap();
                        all.push(path.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
        let mut all = Vec::new();
        walk(dir, dir, &mut all);
        all.sort();
        all
    }

    #[test]
    fn the_argument_says_what_to_do_with_the_profile() {
        assert_eq!(asked("--uninstall"), Some(None));
        assert_eq!(asked("--uninstall=keep"), Some(Some(false)));
        assert_eq!(asked("--uninstall=erase"), Some(Some(true)));
        for other in [
            "--uninstall=",
            "--uninstall=all",
            "--uninstaller",
            "uninstall",
            "",
        ] {
            assert_eq!(asked(other), None, "{other}");
        }
    }

    #[test]
    fn the_profile_stays_unless_it_is_to_be_erased() {
        let data = folder("data");
        let profile = [
            "state.clos",
            "a.key",
            "history/01",
            "files/f",
            "relays/0123/state.clos",
        ];
        let rest = [
            "updates/clos-1.2.3.tar.gz",
            "logs/clos.log",
            "unpacked/clos",
            "instance",
        ];
        for f in profile.iter().chain(&rest) {
            make(&data.join(f));
        }
        remove_data(&data, false).unwrap();
        let mut kept = profile.map(String::from).to_vec();
        kept.sort();
        assert_eq!(files(&data), kept);
        assert!(!data.join("logs").exists() && !data.join("updates").exists());
        // again: nothing is there to remove
        remove_data(&data, false).unwrap();
        assert_eq!(files(&data), kept);

        remove_data(&data, true).unwrap();
        assert!(!data.exists());
        remove_data(&data, true).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_that_cannot_be_erased_is_said_to_be_there() {
        use std::os::unix::fs::PermissionsExt;
        let data = folder("stuck");
        make(&data.join("held/state.clos"));
        let held = data.join("held");
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o500)).unwrap();
        // who runs as root deletes it all the same
        let stuck = std::fs::write(held.join("more"), "").is_err();
        let erased = remove_data(&data, true);
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o700)).ok();
        assert_eq!(erased.is_err(), stuck);
        assert_eq!(data.join("held/state.clos").exists(), stuck);
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn what_the_install_script_put_there_goes_and_nothing_else() {
        let root = folder("linux");
        let (prefix, config) = (root.join("local"), root.join("config"));
        let ours = [
            "bin/clos",
            "bin/clos.previous",
            "bin/.clos.new",
            "share/applications/app.clos.Clos.desktop",
            "share/icons/hicolor/scalable/apps/app.clos.Clos.svg",
            "share/icons/hicolor/1024x1024/apps/app.clos.Clos.png",
        ];
        let theirs = [
            "bin/closer",
            "share/applications/other.desktop",
            "share/icons/hicolor/scalable/apps/other.svg",
        ];
        for f in ours.iter().chain(&theirs) {
            make(&prefix.join(f));
        }
        let list = config.join("mimeapps.list");
        make(&list);
        let text = "[Default Applications]\nx-scheme-handler/clos=app.clos.Clos.desktop\n";
        std::fs::write(&list, text).unwrap();
        let system = System {
            os: Os::Linux,
            home: None,
            config: Some(config.clone()),
        };
        system.remove_program(&prefix.join("bin/clos")).unwrap();
        assert_eq!(files(&prefix), theirs);
        assert_eq!(files(&config), ["mimeapps.list"]);
        let text = std::fs::read_to_string(&list).unwrap();
        assert_eq!(text, "[Default Applications]\n");
        // a second time finds nothing, and is no error
        system.remove_program(&prefix.join("bin/clos")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_app_of_macos_goes_with_what_the_system_kept_about_it() {
        let root = folder("macos");
        let (apps, home) = (root.join("Applications"), root.join("home"));
        let app = apps.join("Clos.app");
        let ours = [
            apps.join("Clos.app/Contents/MacOS/clos"),
            apps.join("Clos.previous/Contents/MacOS/clos"),
            home.join("Library/Caches/app.clos.desktop/data"),
            home.join("Library/Preferences/app.clos.desktop.plist"),
            home.join("Library/Saved Application State/app.clos.desktop.savedState/w"),
        ];
        ours.iter().for_each(|f| make(f));
        make(&apps.join("Other.app/Contents/MacOS/other"));
        make(&home.join("Library/Preferences/app.other.plist"));
        make(&home.join("Documents/clos-backup.clos"));
        let system = System {
            os: Os::Mac,
            home: Some(home.clone()),
            config: None,
        };
        system.remove_program(&app).unwrap();
        assert_eq!(files(&apps), ["Other.app/Contents/MacOS/other"]);
        let left = [
            "Documents/clos-backup.clos",
            "Library/Preferences/app.other.plist",
        ];
        assert_eq!(files(&home), left);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn windows_leaves_the_program_to_its_installer() {
        let system = System {
            os: Os::Windows,
            home: None,
            config: None,
        };
        let place = Path::new("C:/Programs/Clos/clos.exe");
        let all = system.program(place);
        assert!(all.iter().all(|p| p.parent() == place.parent()), "{all:?}");
    }

    #[test]
    fn links_are_forgotten_and_the_other_choices_kept() {
        let ours = "x-scheme-handler/clos=app.clos.Clos.desktop";
        let list = format!("[Default Applications]\ntext/html=web.desktop\n{ours}\n");
        let without = "[Default Applications]\ntext/html=web.desktop\n";
        assert_eq!(without_links(&list).as_deref(), Some(without));
        assert_eq!(without_links(without), None, "nothing to change");
        assert_eq!(without_links(""), None);
        // among others, with or without the last semicolon
        let list = "[Added Associations]\nx-scheme-handler/clos=a.desktop;app.clos.Clos.desktop;\n";
        let without = "[Added Associations]\nx-scheme-handler/clos=a.desktop;\n";
        assert_eq!(without_links(list).as_deref(), Some(without));
        let list = "x-scheme-handler/clos=app.clos.Clos.desktop;b.desktop";
        assert_eq!(
            without_links(list).as_deref(),
            Some("x-scheme-handler/clos=b.desktop\n")
        );
        // another program's, or another link
        for other in [
            "x-scheme-handler/clos=b.desktop\n",
            "x-scheme-handler/closer=app.clos.Clos.desktop\n",
        ] {
            assert_eq!(without_links(other), None, "{other}");
        }
    }

    #[test]
    fn the_package_is_removed_as_the_system_installed_it() {
        let dpkg = folder("dpkg");
        assert_eq!(package_command(&dpkg), "sudo dnf remove clos");
        make(&dpkg.join("clos.list"));
        assert_eq!(package_command(&dpkg), "sudo apt remove clos");
        std::fs::remove_dir_all(dpkg).unwrap();
    }

    #[test]
    fn nothing_runs_on_a_profile_that_is_not_there() {
        let all = Desks::new(folder("nobody"));
        assert!(quit(&all, None));
        // a profile that is closed keeps nobody waiting either
        all.add("Work").unwrap();
        assert!(quit(&all, Some("")));
        std::fs::remove_dir_all(all.root()).unwrap();
    }
}
