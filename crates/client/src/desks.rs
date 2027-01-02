//! What the user calls their profiles: one for home and one for work, say.
//! Each is a data folder of its own, with its relays ([`crate::Profiles`]),
//! its settings and its passphrase, and an app of its own runs it: two can
//! be open at once, each in its window, and nothing links one to another.
//!
//! The first is the data folder itself, the others are in `profiles/` there,
//! under a random name. What the user calls one is in a file beside its
//! data, which is read while the profile is closed: it is not secret from
//! who can read the folder, and the relays never see it.

use crate::profiles::is_name;
use crate::store::disk::Lock;
use crate::store::{in_use, write_over};
use std::path::{Path, PathBuf};

/// Before the name of the profile that the app is to open.
pub const ARGUMENT: &str = "--profile=";
/// Most characters in what the user calls a profile.
pub const MAX_NAME: usize = 32;

/// The folder of the profiles other than the first.
const FOLDER: &str = "profiles";
/// The file of what the user calls a profile.
const NAME: &str = "name";
/// After the name of a folder that is being deleted.
const GONE: &str = ".gone";
/// Held by the app that looks after the updates.
const UPDATER: &str = "updater";

/// Where the profiles of this user of the computer are.
#[derive(Clone, Debug)]
pub struct Desks {
    root: PathBuf,
}

/// One of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desk {
    /// Empty for the first.
    pub id: String,
    /// What the user calls it: nothing yet, for the first.
    pub name: String,
    /// An app runs it.
    pub open: bool,
}

/// Why a profile was not made, renamed or deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// A profile needs a name.
    NoName,
    /// Another one has that name.
    Taken,
    /// An app runs it.
    Open,
    /// The first one holds the others.
    First,
    /// It is not there.
    Gone,
    Disk(String),
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Self {
        Self::Disk(e.to_string())
    }
}

/// The app that holds it is the one that installs the updates: the others
/// leave the program alone.
pub struct Updater(#[expect(dead_code, reason = "held until the app ends")] Lock);

impl Desks {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The data folder of a profile.
    pub fn path(&self, id: &str) -> PathBuf {
        match id {
            "" => self.root.clone(),
            id => self.root.join(FOLDER).join(id),
        }
    }

    /// Whether there is such a profile.
    pub fn has(&self, id: &str) -> bool {
        id.is_empty() || is_name(id) && self.path(id).join(NAME).is_file()
    }

    /// What the user calls a profile.
    pub fn name(&self, id: &str) -> String {
        let name = std::fs::read_to_string(self.path(id).join(NAME));
        clean(&name.unwrap_or_default())
    }

    /// The first, then the others by name.
    pub fn list(&self) -> Vec<Desk> {
        let desk = |id: String| Desk {
            name: self.name(&id),
            open: in_use(&self.path(&id)),
            id,
        };
        let found = std::fs::read_dir(self.root.join(FOLDER));
        let found = found.into_iter().flatten().flatten();
        let mut others = Vec::new();
        for name in found.filter_map(|f| f.file_name().into_string().ok()) {
            if name.ends_with(GONE) {
                // what a deletion that was stopped left
                let _ = std::fs::remove_dir_all(self.root.join(FOLDER).join(name));
            } else if self.has(&name) {
                others.push(desk(name));
            }
        }
        others.sort_by_cached_key(|d| d.name.to_lowercase());
        [desk(String::new())].into_iter().chain(others).collect()
    }

    /// Whether an app runs another profile than `id`.
    pub fn others_open(&self, id: &str) -> bool {
        self.list().iter().any(|d| d.open && d.id != id)
    }

    fn named(&self, name: &str, but: Option<&str>) -> Result<String, Refused> {
        let name = clean(name);
        if name.is_empty() {
            return Err(Refused::NoName);
        }
        let same =
            |d: &Desk| Some(d.id.as_str()) != but && d.name.to_lowercase() == name.to_lowercase();
        match self.list().iter().any(same) {
            true => Err(Refused::Taken),
            false => Ok(name),
        }
    }

    /// One more profile, empty until an app opens it. Returns its id.
    pub fn add(&self, name: &str) -> Result<String, Refused> {
        let name = self.named(name, None)?;
        let id = crate::Profiles::fresh();
        let dir = self.path(&id);
        std::fs::create_dir_all(&dir)?;
        private(&self.root.join(FOLDER));
        private(&dir);
        write_over(&dir.join(NAME), name.as_bytes())?;
        Ok(id)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<(), Refused> {
        if !self.has(id) {
            return Err(Refused::Gone);
        }
        let name = self.named(name, Some(id))?;
        std::fs::create_dir_all(self.path(id))?;
        Ok(write_over(&self.path(id).join(NAME), name.as_bytes())?)
    }

    /// Delete a profile for good, with all its relays: only one that no app
    /// runs, and never the first, whose folder holds the others.
    pub fn erase(&self, id: &str) -> Result<(), Refused> {
        if id.is_empty() {
            return Err(Refused::First);
        }
        if !self.has(id) {
            return Err(Refused::Gone);
        }
        let dir = self.path(id);
        let free = Lock::of(&dir)?.ok_or(Refused::Open)?;
        // Windows does not move a folder with an open file: from here to the
        // new name, an app that starts on this profile would lose its data,
        // which are going anyway
        drop(free);
        // under a name that no app opens, so that it is gone at once or not
        // at all
        let gone = self.root.join(FOLDER).join(format!("{id}{GONE}"));
        std::fs::rename(&dir, &gone)?;
        Ok(std::fs::remove_dir_all(gone)?)
    }

    /// Start the app of a profile, or show its window if it runs.
    pub fn open(&self, id: &str) -> std::io::Result<()> {
        let mut app = command(std::env::current_exe()?, id).spawn()?;
        // it outlives this app; while both run, it is not left as a zombie
        std::thread::Builder::new()
            .name("clos-profile".into())
            .spawn(move || _ = app.wait())?;
        Ok(())
    }

    /// Become the app that installs the updates, if no app that runs is.
    pub fn updater(&self) -> Option<Updater> {
        std::fs::create_dir_all(&self.root).ok()?;
        let held = std::fs::File::create(self.root.join(UPDATER)).ok()?;
        Lock::take(held).map(Updater)
    }

    /// Where the updates are kept, for all the profiles.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// What starts the app on a profile: the first is the one it opens when
/// nothing is said. The passphrase that this app was started with is not
/// passed on: each profile has its own.
fn command(app: PathBuf, id: &str) -> std::process::Command {
    let mut app = std::process::Command::new(app);
    if !id.is_empty() {
        app.arg(format!("{ARGUMENT}{id}"));
    }
    app
}

/// Only this user reads the folder, as [`crate::store`] does for the first.
fn private(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// A name as it is kept: on one line, without spaces around, not too long.
pub fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    name.trim()
        .chars()
        .take(MAX_NAME)
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desks(name: &str) -> Desks {
        let name = format!("clos-desks-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        Desks::new(dir)
    }

    /// What the app that runs a profile holds.
    fn run(all: &Desks, id: &str) -> Lock {
        Lock::of(&all.path(id)).unwrap().unwrap()
    }

    fn names(all: &Desks) -> Vec<String> {
        all.list().into_iter().map(|d| d.name).collect()
    }

    #[test]
    fn names_are_kept_clean() {
        assert_eq!(clean("  Work \n"), "Work");
        assert_eq!(clean("a\tb\u{7}"), "ab");
        assert_eq!(clean(&"é".repeat(40)), "é".repeat(MAX_NAME));
        let cut = format!("{} b", "a".repeat(MAX_NAME - 1));
        assert_eq!(clean(&cut), "a".repeat(MAX_NAME - 1));
        assert_eq!(clean(" \n"), "");
    }

    #[test]
    fn profiles_are_made_listed_and_renamed() {
        let all = desks("list");
        let first = Desk {
            id: String::new(),
            name: String::new(),
            open: false,
        };
        assert_eq!(all.list(), [first], "the first is always there");
        assert!(all.has("") && !all.has("0123456789abcdef") && !all.has("../x"));
        let work = all.add(" Work ").unwrap();
        let games = all.add("games").unwrap();
        assert!(is_name(&work) && all.has(&work));
        assert_eq!(all.path(&work), all.root().join("profiles").join(&work));
        assert_eq!(names(&all), ["", "games", "Work"]);
        #[cfg(unix)]
        for dir in [all.path(&work), all.root().join("profiles")] {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "only for this user");
        }
        let args = |id: &str| {
            let app = command("clos".into(), id);
            assert_eq!(app.get_program(), "clos");
            let args = app.get_args().map(|a| a.to_str().unwrap().to_string());
            args.collect::<Vec<_>>()
        };
        assert_eq!(args(""), [""; 0]);
        assert_eq!(args(&work), [format!("--profile={work}")]);
        assert_eq!(all.add("WORK"), Err(Refused::Taken));
        assert_eq!(all.add(" "), Err(Refused::NoName));
        assert_eq!(all.rename(&games, "work"), Err(Refused::Taken));
        assert_eq!(all.rename(&games, ""), Err(Refused::NoName));
        assert_eq!(all.rename("0123456789abcdef", "x"), Err(Refused::Gone));
        // its own name, written another way
        all.rename(&work, "WORK").unwrap();
        all.rename("", "Home").unwrap();
        assert_eq!(all.add("home"), Err(Refused::Taken));
        all.rename(&games, "Zoo").unwrap();
        assert_eq!(names(&all), ["Home", "WORK", "Zoo"]);
        assert_eq!(all.name(&games), "Zoo");
        // what is not a profile is not listed, nor touched
        let other = all.root().join("profiles/0123456789abcdef");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(all.root().join("profiles/else")).unwrap();
        assert_eq!(all.list().len(), 3);
        assert!(other.exists());
        std::fs::remove_dir_all(all.root()).unwrap();
    }

    #[test]
    fn a_profile_that_runs_is_told_and_is_not_deleted() {
        let all = desks("open");
        let work = all.add("Work").unwrap();
        assert!(!all.others_open("") && !all.others_open(&work));
        let app = run(&all, &work);
        assert!(all.list()[1].open && !all.list()[0].open);
        assert!(all.others_open("") && !all.others_open(&work));
        assert_eq!(all.erase(&work), Err(Refused::Open));
        assert!(all.has(&work));
        drop(app);
        let first = run(&all, "");
        assert!(all.others_open(&work) && !all.others_open(""));
        std::fs::write(all.path(&work).join("state.clos"), "x").unwrap();
        std::fs::create_dir_all(all.path(&work).join("relays/0123456789abcdef")).unwrap();
        all.erase(&work).unwrap();
        assert!(!all.path(&work).exists() && !all.has(&work));
        assert_eq!(all.erase(&work), Err(Refused::Gone));
        assert_eq!(all.erase(""), Err(Refused::First));
        assert_eq!(all.erase("../.."), Err(Refused::Gone));
        assert_eq!(names(&all), [""]);
        drop(first);
        std::fs::remove_dir_all(all.root()).unwrap();
    }

    #[test]
    fn a_deletion_that_was_stopped_is_finished() {
        let all = desks("gone");
        let work = all.add("Work").unwrap();
        let gone = all.root().join(format!("profiles/{work}.gone"));
        std::fs::rename(all.path(&work), &gone).unwrap();
        assert_eq!(names(&all), [""]);
        assert!(!gone.exists());
        std::fs::remove_dir_all(all.root()).unwrap();
    }

    #[test]
    fn one_app_at_a_time_installs_the_updates() {
        let all = desks("updater");
        let first = all.updater();
        assert!(first.is_some());
        assert!(all.updater().is_none());
        drop(first);
        assert!(all.updater().is_some());
        std::fs::remove_dir_all(all.root()).unwrap();
    }
}
