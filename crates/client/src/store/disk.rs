//! Profiles in files, for the desktop.

use super::cut;
use super::history::{PageId, Pages};
use super::seal::Saved;
use super::*;
use crate::profiles;
use anyhow::{Context, bail};
use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

/// A profile exists as soon as it has this file.
const STATE: &str = "state.clos";
/// The order of the profiles, beside the first.
const ORDER: &str = "relays.list";

/// The lock of a profile. Closing the file is not enough to release it: a
/// program that is being started holds the open files too, for an instant.
pub(crate) struct Lock(File);

impl Lock {
    pub(crate) fn take(file: File) -> Option<Self> {
        file.try_lock().is_ok().then_some(Self(file))
    }

    /// That of the data folder `dir`, unless an app runs there.
    pub(crate) fn of(dir: &Path) -> std::io::Result<Option<Self>> {
        std::fs::create_dir_all(dir)?;
        Ok(Self::take(File::create(dir.join("lock"))?))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub struct Storage {
    dir: PathBuf,
    pub sealer: Sealer,
    /// The pages that go with the state on disk.
    pages: Pages,
    /// The key files do not match the sealer yet: the next save fixes it.
    key_changed: bool,
    /// The save under way: the pages that go with its state, and how it ends.
    saving: Option<(Pages, oneshot::Receiver<Written>)>,
    lock: Arc<Lock>,
    /// How long the disk takes.
    #[cfg(test)]
    pub(crate) slow: std::time::Duration,
}

/// What a save writes. It holds the lock of the profile, as it may go on
/// after the [`Storage`] is gone.
struct Write {
    dir: PathBuf,
    state: Vec<u8>,
    new: Vec<(PageId, Vec<u8>)>,
    old: Vec<PageId>,
    /// The key of the state, if it has a file.
    key: Option<(PathBuf, Zeroizing<[u8; 32]>)>,
    key_changed: bool,
    _lock: Arc<Lock>,
    #[cfg(test)]
    slow: std::time::Duration,
}

/// What a save left on the disk.
struct Written {
    /// The new state is there. It may be so though the save failed.
    state: bool,
    /// The key files are still to be put right.
    key_changed: bool,
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    cut::step()?;
    let mut f = o.open(path)?;
    let (start, end) = data.split_at(data.len() / 2);
    f.write_all(start)?;
    cut::step()?;
    f.write_all(end)?;
    f.sync_all()
}

/// The same in place of the file there, if any: whatever stops it, `path` has
/// the old content or the new one.
pub(crate) fn replace(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    write_private(Path::new(&tmp), data)?;
    cut::step()?;
    std::fs::rename(tmp, path)
}

/// Makes the files just created in `dir`, or renamed there, survive a
/// power cut. (NTFS does it on its own, and cannot open a directory.)
pub(super) fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// The profiles of [`crate::profiles`] that exist. Those half erased are
/// finished with.
pub(crate) async fn profiles(root: &Path) -> Result<Vec<String>> {
    let mut names = vec![String::new()];
    match std::fs::read_dir(root.join(profiles::RELAYS)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        r => {
            let found = r.context("read the profiles")?.flatten();
            let found = found.filter_map(|f| f.file_name().into_string().ok());
            names.extend(found.filter(|n| profiles::is_name(n)));
        }
    }
    let mut there = Vec::new();
    for name in names {
        if profiles::path(root, &name).join(STATE).exists() {
            there.push(name);
        } else if let Err(e) = erase(root, &name).await {
            tracing::warn!("what is left of a profile could not be deleted: {e:#}");
        }
    }
    Ok(there)
}

pub(crate) async fn order(root: &Path) -> String {
    std::fs::read_to_string(root.join(ORDER)).unwrap_or_default()
}

pub(crate) async fn set_order(root: &Path, order: &str) -> Result<()> {
    std::fs::create_dir_all(root)?;
    replace(&root.join(ORDER), order.as_bytes())?;
    Ok(sync_dir(root)?)
}

/// The state goes first: without it, there is no profile. Then its keys, and
/// what they opened.
pub(crate) async fn erase(root: &Path, name: &str) -> Result<()> {
    let dir = profiles::path(root, name);
    let gone = |r: std::io::Result<()>| match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let remove = |path: &Path| gone(cut::step().and_then(|()| std::fs::remove_file(path)));
    remove(&dir.join(STATE))?;
    if !dir.exists() {
        return Ok(());
    }
    sync_dir(&dir)?;
    for f in std::fs::read_dir(&dir)?.flatten() {
        let name = f.file_name();
        if name.to_string_lossy().starts_with("state") {
            remove(&f.path())?;
        }
    }
    if !name.is_empty() {
        cut::step()?;
        return Ok(gone(std::fs::remove_dir_all(dir))?);
    }
    // the others, and what is of no profile, stay
    for of_profile in ["history", "files"] {
        cut::step()?;
        gone(std::fs::remove_dir_all(dir.join(of_profile)))?;
    }
    Ok(())
}

fn hex(id: &[u8; 16]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn page_file(dir: &Path, id: &PageId) -> PathBuf {
    dir.join("history").join(hex(id))
}

/// The random key of the state that has this salt. A new key has a file of
/// its own, so that the state on disk keeps its key until another replaces
/// it.
fn key_file(dir: &Path, salt: &[u8; 16]) -> PathBuf {
    dir.join(format!("state-{}.key", hex(salt)))
}

/// The file of the key of `sealer`, if it has one.
fn key_of(dir: &Path, sealer: &Sealer) -> Option<PathBuf> {
    sealer.stored_key().map(|_| key_file(dir, sealer.salt()))
}

/// Remove the keys but `used`, that of the state on disk.
fn remove_old_keys(dir: &Path, used: Option<&Path>) -> std::io::Result<()> {
    for f in std::fs::read_dir(dir)? {
        let f = f?;
        let name = f.file_name();
        let name = name.to_string_lossy();
        let key = name.starts_with("state-") && name.ends_with(".key");
        if key && Some(&*f.path()) != used {
            cut::step()?;
            std::fs::remove_file(f.path())?;
        }
    }
    Ok(())
}

/// The state, with what is saved apart.
fn read_pages(dir: &Path, saved: Saved) -> Result<(Pages, State)> {
    let read = saved.read(|id| match std::fs::read(page_file(dir, id)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        r => r.context("read the messages"),
    })?;
    // left by a save that did not finish
    let known: HashSet<PathBuf> = read.0.ids().map(|id| page_file(dir, id)).collect();
    for f in std::fs::read_dir(dir.join("history"))?.flatten() {
        if !known.contains(&f.path()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    Ok(read)
}

/// Whether an app has opened the profile in `dir`.
pub fn in_use(dir: &Path) -> bool {
    File::open(dir.join("lock")).is_ok_and(|lock| Lock::take(lock).is_none())
}

impl Storage {
    /// Open (or create) the data directory, take the instance lock and load the state.
    pub fn open(dir: &Path, passphrase: Option<&str>, now: u64) -> Result<(Self, State)> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let Some(lock) = Lock::take(File::create(dir.join("lock"))?) else {
            bail!("another Clos instance is already using {}", dir.display());
        };
        std::fs::create_dir_all(dir.join("history"))?;
        let path = dir.join(STATE);
        if path.exists() {
            let bytes = std::fs::read(&path)?;
            let key = |salt: &_| std::fs::read(key_file(dir, salt)).ok();
            let (sealer, saved) = Sealer::open(&bytes, passphrase, key)?;
            let (pages, st) = read_pages(dir, saved)?;
            // left by a save that did not finish
            let key_changed = remove_old_keys(dir, key_of(dir, &sealer).as_deref()).is_err();
            Ok((
                Self {
                    dir: dir.to_path_buf(),
                    sealer,
                    pages,
                    key_changed,
                    saving: None,
                    lock: Arc::new(lock),
                    #[cfg(test)]
                    slow: Default::default(),
                },
                st,
            ))
        } else {
            let mut st = State::new(now);
            let mut s = Self {
                dir: dir.to_path_buf(),
                sealer: Sealer::create(passphrase)?,
                pages: Pages::default(),
                key_changed: true,
                saving: None,
                lock: Arc::new(lock),
                #[cfg(test)]
                slow: Default::default(),
            };
            s.save(&mut st)?;
            Ok((s, st))
        }
    }

    #[cfg(test)]
    pub(super) fn page(&self, conv: &crate::api::ConvId) -> &PageId {
        self.pages.first_of(conv)
    }

    /// Seal the profile with `passphrase` from the next save on, or
    /// without one with a random key kept beside it.
    pub fn set_passphrase(&mut self, passphrase: Option<&str>) -> Result<()> {
        self.sealer = Sealer::create(passphrase)?;
        self.key_changed = true;
        Ok(())
    }

    /// The profile of a backup, which replaces this one at the next save. Not
    /// if its identity is one of those that are `here`.
    pub fn restore(
        &mut self,
        backup: &[u8],
        passphrase: &str,
        here: &[IdentityKey],
    ) -> Result<State> {
        let (sealer, st) = Sealer::open_backup(backup, passphrase, here)?;
        (self.sealer, self.key_changed) = (sealer, true);
        Ok(st)
    }

    /// Where files sent and received are cached (sealed).
    pub fn files_dir(&self) -> Option<PathBuf> {
        Some(self.dir.join("files"))
    }

    /// Save what changed since the last save.
    pub fn save(&mut self, st: &mut State) -> Result<()> {
        let (write, pages) = self.prepare(st)?;
        let (written, result) = write.run();
        self.end(pages, written);
        result
    }

    /// The same without waiting for the disk, which may take seconds; the end
    /// is reported as `Internal::Saved`, to pass on to
    /// [`Storage::save_ended`]. The next save must wait for it.
    pub fn persist(
        &mut self,
        st: &mut State,
        notify: &tokio::sync::mpsc::UnboundedSender<crate::engine::Internal>,
    ) -> Persist {
        let (write, pages) = match self.prepare(st) {
            Ok(w) => w,
            Err(e) => return Persist::Failed(e),
        };
        let (tx, rx) = oneshot::channel();
        self.saving = Some((pages, rx));
        let run = tokio::task::spawn_blocking(move || {
            let (written, result) = write.run();
            let _ = tx.send(written);
            result.map_err(|e| format!("{e:#}"))
        });
        let notify = notify.clone();
        tokio::spawn(async move {
            let result = run.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = notify.send(crate::engine::Internal::Saved(result));
        });
        Persist::Pending
    }

    pub fn save_ended(&mut self, _ok: bool) {
        if let Some((pages, mut written)) = self.saving.take() {
            let nothing = Written {
                state: false,
                key_changed: true,
            };
            self.end(pages, written.try_recv().unwrap_or(nothing));
        }
    }

    fn prepare(&mut self, st: &mut State) -> Result<(Write, Pages)> {
        let (state, changes) = self.sealer.save(&self.pages, st)?;
        let key = self.sealer.stored_key().map(|k| Zeroizing::new(*k));
        let write = Write {
            dir: self.dir.clone(),
            state,
            new: changes.new,
            old: changes.old,
            key: key_of(&self.dir, &self.sealer).zip(key),
            // it may change again before the end
            key_changed: std::mem::take(&mut self.key_changed),
            _lock: self.lock.clone(),
            #[cfg(test)]
            slow: self.slow,
        };
        Ok((write, changes.pages))
    }

    fn end(&mut self, pages: Pages, written: Written) {
        if written.state {
            self.pages = pages;
        }
        self.key_changed |= written.key_changed;
    }
}

impl Write {
    /// A new random key is written before the state it opens, beside the last
    /// one, which is removed after: whatever stops the save, the state on
    /// disk still opens. A key that cannot be removed fails the save (the
    /// next one tries again): left next to the state, it would open it
    /// without the passphrase.
    fn run(self) -> (Written, Result<()>) {
        #[cfg(test)]
        std::thread::sleep(self.slow);
        let mut written = Written {
            state: false,
            key_changed: self.key_changed,
        };
        if let Err(e) = self.write() {
            // the state on disk lists none of them
            self.remove_pages(self.new.iter().map(|(id, _)| id));
            return (written, Err(e));
        }
        written.state = true;
        let result = self.clean();
        written.key_changed &= result.is_err();
        (written, result)
    }

    /// Write the new pages, then the sealed state in place of the last.
    fn write(&self) -> Result<()> {
        for (id, sealed) in &self.new {
            write_private(&page_file(&self.dir, id), sealed)?;
        }
        // next to nothing when no page is new
        sync_dir(&self.dir.join("history"))?;
        if self.key_changed
            && let Some((file, key)) = &self.key
        {
            replace(file, &key[..])?;
            sync_dir(&self.dir)?;
        }
        Ok(replace(&self.dir.join(STATE), &self.state)?)
    }

    /// Remove what the new state replaced.
    fn clean(&self) -> Result<()> {
        // for good, before
        sync_dir(&self.dir)?;
        self.remove_pages(&self.old);
        if self.key_changed {
            let used = self.key.as_ref().map(|(file, _)| &**file);
            remove_old_keys(&self.dir, used).context("could not remove the old state key")?;
        }
        Ok(())
    }

    /// One that cannot be removed now is at the next start.
    fn remove_pages<'a>(&self, ids: impl IntoIterator<Item = &'a PageId>) {
        for id in ids {
            let _ = cut::step().and_then(|()| std::fs::remove_file(page_file(&self.dir, id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_crypto::prims::random;

    #[test]
    fn a_profile_opens_again_though_a_program_that_starts_has_its_files() {
        let dir = std::env::temp_dir().join(format!("clos-lock-{}", hex(&random())));
        let (s, _) = Storage::open(&dir, None, 0).unwrap();
        let copy = s.lock.0.try_clone().unwrap();
        assert!(in_use(&dir));
        drop(s);
        assert!(!in_use(&dir));
        assert!(Storage::open(&dir, None, 0).is_ok());
        drop(copy);
        std::fs::remove_dir_all(dir).ok();
    }
}
