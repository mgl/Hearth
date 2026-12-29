//! The profiles of one person: one for each relay they use, with an identity
//! of its own, so that two relays cannot tell that it is the same person.
//!
//! The first is at the root (the data directory, or the name of the profile
//! in a browser), the others are in `relays/` there. The profiles that exist
//! are those that have a state: a list beside them only gives their order,
//! and losing it loses nothing.

use anyhow::Result;
use std::path::{Path, PathBuf};

#[cfg(target_arch = "wasm32")]
use crate::store::browser as place;
#[cfg(not(target_arch = "wasm32"))]
use crate::store::disk as place;

/// Most relays that an app is connected to at once: each has its own
/// connections and its own copy of the messages in memory.
pub const MAX_RELAYS: usize = 16;

/// The folder of the profiles other than the first.
pub(crate) const RELAYS: &str = "relays";

/// Where the profiles of someone are.
#[derive(Clone, Debug)]
pub struct Profiles {
    root: PathBuf,
}

impl Profiles {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// For [`crate::ClientConfig::data_dir`].
    pub fn path(&self, name: &str) -> PathBuf {
        path(&self.root, name)
    }

    /// The name of one more profile, which exists once a client opened it.
    pub fn fresh() -> String {
        let name: [u8; 8] = hearth_crypto::prims::random();
        name.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Those to open, in order: a first one for who has none.
    pub async fn list(&self) -> Result<Vec<String>> {
        let there = place::profiles(&self.root).await?;
        let order = place::order(&self.root).await;
        Ok(ordered(there, &order))
    }

    /// The order they are shown in from now on.
    pub async fn set_order(&self, names: &[String]) -> Result<()> {
        place::set_order(&self.root, &names.join("\n")).await
    }

    /// Delete a profile for good. Its client must have stopped.
    pub async fn erase(&self, name: &str) -> Result<()> {
        place::erase(&self.root, name).await
    }
}

/// The first profile has no name.
pub(crate) fn path(root: &Path, name: &str) -> PathBuf {
    match name {
        "" => root.to_path_buf(),
        // the same in a browser, where it is no path
        name => PathBuf::from(format!("{}/{RELAYS}/{name}", root.display())),
    }
}

/// What [`Profiles::fresh`] gives: nothing else in the folder is a profile.
pub(crate) fn is_name(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Those that are there, in this order; those it does not name come last.
fn ordered(mut there: Vec<String>, order: &str) -> Vec<String> {
    there.sort();
    let rank = |name: &String| order.split('\n').position(|n| n == name);
    there.sort_by_key(|name| rank(name).unwrap_or(usize::MAX));
    if there.is_empty() {
        there.push(String::new());
    }
    there
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::store::{Storage, cut};

    fn root(name: &str) -> PathBuf {
        let name = format!("hearth-profiles-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names<const N: usize>(names: [&str; N]) -> Vec<String> {
        names.map(String::from).to_vec()
    }

    #[test]
    fn the_order_is_kept_and_what_it_misses_comes_last() {
        let of = |there: &[&str], order| {
            let there = there.iter().map(|n| n.to_string()).collect();
            ordered(there, order)
        };
        assert_eq!(of(&[], ""), [""], "a first profile");
        assert_eq!(of(&[], "b\na"), [""]);
        // the first profile has no name, and may come after others
        assert_eq!(of(&["b", "", "a"], "b\n"), ["b", "", "a"]);
        assert_eq!(of(&["b", "a"], "gone\na"), ["a", "b"]);
    }

    #[tokio::test]
    async fn profiles_are_listed_moved_and_erased() {
        let root = root("list");
        let all = Profiles::new(&root);
        assert_eq!(all.list().await.unwrap(), [""], "nothing there yet");
        let more = Profiles::fresh();
        assert!(is_name(&more) && !is_name("lost+found") && !is_name(&more[1..]));
        for name in ["", &more] {
            Storage::open(&all.path(name), None, 0).unwrap();
        }
        std::fs::create_dir_all(root.join(RELAYS).join("something else")).unwrap();
        std::fs::create_dir_all(all.path(&Profiles::fresh())).unwrap();
        assert_eq!(all.list().await.unwrap(), names(["", &more]));
        all.set_order(&names([&more, ""])).await.unwrap();
        assert_eq!(all.list().await.unwrap(), names([&more, ""]));

        // the first one goes, and leaves the others and what is not its own
        std::fs::write(root.join("instance"), "").unwrap();
        std::fs::create_dir_all(root.join("files")).unwrap();
        all.erase("").await.unwrap();
        assert_eq!(all.list().await.unwrap(), names([&more]));
        let mut left: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().collect();
        left.sort_by_key(|f| f.file_name());
        let left: Vec<_> = left.iter().map(|f| f.file_name()).collect();
        assert_eq!(left, ["instance", "lock", "relays", "relays.list"]);
        let opened = Storage::open(&all.path(&more), None, 0);
        assert!(opened.is_ok());
        drop(opened);

        all.erase(&more).await.unwrap();
        assert!(!all.path(&more).exists());
        assert_eq!(all.list().await.unwrap(), [""]);
        // nothing is there any more
        all.erase(&more).await.unwrap();

        // a state that cannot be deleted is not said to be
        let stuck = Profiles::fresh();
        std::fs::create_dir_all(all.path(&stuck).join("state.hearth")).unwrap();
        assert!(all.erase(&stuck).await.is_err());
        std::fs::remove_dir_all(all.path(&stuck)).unwrap();

        // not to be taken for someone who has a single one
        std::fs::remove_dir(root.join(RELAYS).join("something else")).unwrap();
        std::fs::remove_dir(root.join(RELAYS)).unwrap();
        std::fs::write(root.join(RELAYS), "").unwrap();
        assert!(all.list().await.is_err(), "they cannot be read");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_profile_half_erased_does_not_come_back() {
        for first in [true, false] {
            for cut_at in 0.. {
                let root = root(&format!("cut-{first}"));
                let all = Profiles::new(&root);
                let (gone, kept) = match first {
                    true => (String::new(), Profiles::fresh()),
                    false => (Profiles::fresh(), String::new()),
                };
                for name in [&gone, &kept] {
                    Storage::open(&all.path(name), None, 0).unwrap();
                }
                cut::before(cut_at);
                let erased = all.erase(&gone).await.is_ok();
                cut::before(usize::MAX);
                let list = all.list().await.unwrap();
                assert!(list.contains(&kept));
                if list.contains(&gone) {
                    assert_eq!(cut_at, 0, "only if nothing was done");
                    assert!(Storage::open(&all.path(&gone), None, 0).is_ok());
                } else {
                    // the next start finished it
                    let keys = std::fs::read_dir(all.path(&gone));
                    let keys = keys.into_iter().flatten().flatten();
                    let keys = keys.filter(|f| f.path().extension().is_some_and(|e| e == "key"));
                    assert_eq!(keys.count(), 0);
                }
                std::fs::remove_dir_all(root).unwrap();
                if erased {
                    assert!(cut_at > 1);
                    break;
                }
            }
        }
    }
}
