//! Profiles in files, for the desktop.

use super::cut;
use super::history::{History, PageId, Pages};
use super::*;
use crate::api::ConvId;
use anyhow::{Context, bail};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};

pub struct Storage {
    dir: PathBuf,
    pub sealer: Sealer,
    /// The pages that go with the state on disk.
    pages: Pages,
    /// The key files do not match the sealer yet: the next save fixes it.
    key_changed: bool,
    _lock: File,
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

/// Remove the keys that `sealer`, which sealed the state on disk, does not
/// use.
fn remove_old_keys(dir: &Path, sealer: &Sealer) -> std::io::Result<()> {
    let used = sealer.stored_key().map(|_| key_file(dir, sealer.salt()));
    for f in std::fs::read_dir(dir)? {
        let f = f?;
        let name = f.file_name();
        let name = name.to_string_lossy();
        let key = name.starts_with("state-") && name.ends_with(".key");
        if key && Some(f.path()) != used {
            cut::step()?;
            std::fs::remove_file(f.path())?;
        }
    }
    Ok(())
}

/// The messages of each conversation. A page that is gone or damaged
/// costs its messages, not the profile.
fn read_pages(dir: &Path, pages: &mut Pages) -> Result<HashMap<ConvId, History>> {
    let mut read = HashMap::with_capacity(pages.len());
    for (conv, page) in pages.iter_mut() {
        let sealed = match std::fs::read(page_file(dir, &page.id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            r => r.context("read the messages")?,
        };
        match page.open(&sealed) {
            Ok(h) => drop(read.insert(*conv, h)),
            Err(e) => tracing::error!("the messages of a conversation are lost: {e:#}"),
        }
    }
    // left by a save that did not finish
    let known: HashSet<PathBuf> = pages.values().map(|p| page_file(dir, &p.id)).collect();
    for f in std::fs::read_dir(dir.join("history"))?.flatten() {
        if !known.contains(&f.path()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    Ok(read)
}

impl Storage {
    /// Open (or create) the data directory, take the instance lock and load the state.
    pub fn open(dir: &Path, passphrase: Option<&str>, now: u64) -> Result<(Storage, State)> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let lock = File::create(dir.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("another Hearth instance is already using {}", dir.display());
        }
        std::fs::create_dir_all(dir.join("history"))?;
        let path = dir.join("state.hearth");
        if path.exists() {
            let bytes = std::fs::read(&path)?;
            let key = |salt: &_| std::fs::read(key_file(dir, salt)).ok();
            let (sealer, mut pages, mut st) = Sealer::open(&bytes, passphrase, key)?;
            st.history = read_pages(dir, &mut pages)?;
            // left by a save that did not finish
            let key_changed = remove_old_keys(dir, &sealer).is_err();
            Ok((
                Storage {
                    dir: dir.to_path_buf(),
                    sealer,
                    pages,
                    key_changed,
                    _lock: lock,
                },
                st,
            ))
        } else {
            let mut st = State::new(hearth_crypto::Identity::generate().to_secret(), now);
            let mut s = Storage {
                dir: dir.to_path_buf(),
                sealer: Sealer::create(passphrase)?,
                pages: Pages::new(),
                key_changed: true,
                _lock: lock,
            };
            s.save(&mut st)?;
            Ok((s, st))
        }
    }

    #[cfg(test)]
    pub(super) fn page(&self, conv: &ConvId) -> &history::Page {
        &self.pages[conv]
    }

    /// Seal the profile with `passphrase` from the next save on, or
    /// without one with a random key kept beside it.
    pub fn set_passphrase(&mut self, passphrase: Option<&str>) -> Result<()> {
        self.sealer = Sealer::create(passphrase)?;
        self.key_changed = true;
        Ok(())
    }

    /// The profile of a backup, which replaces this one at the next save.
    pub fn restore(&mut self, backup: &[u8], passphrase: &str) -> Result<State> {
        let (sealer, st) = Sealer::open_backup(backup, passphrase)?;
        (self.sealer, self.key_changed) = (sealer, true);
        Ok(st)
    }

    /// Where files sent and received are cached (sealed).
    pub fn files_dir(&self) -> Option<PathBuf> {
        Some(self.dir.join("files"))
    }

    /// Save what changed since the last save. A new random key is written
    /// before the state it opens, beside the last one, which is removed
    /// after: whatever stops the save, the state on disk still opens. A key that cannot be removed fails the save (the next one
    /// tries again): left next to the state, it would open it without the
    /// passphrase.
    pub fn save(&mut self, st: &mut State) -> Result<()> {
        let (state, changes) = self.sealer.save(&self.pages, st)?;
        if let Err(e) = self.write(&state, &changes.new) {
            // the state on disk lists none of them
            self.remove_pages(changes.new.iter().map(|(id, _)| id));
            return Err(e);
        }
        self.pages = changes.pages;
        // for good, before what the state replaced goes
        sync_dir(&self.dir)?;
        self.remove_pages(&changes.old);
        if self.key_changed {
            remove_old_keys(&self.dir, &self.sealer)
                .context("could not remove the old state key")?;
        }
        self.key_changed = false;
        Ok(())
    }

    /// Write the new pages, then the sealed state in place of the last.
    fn write(&self, state: &[u8], new: &[(PageId, Vec<u8>)]) -> Result<()> {
        for (id, sealed) in new {
            write_private(&page_file(&self.dir, id), sealed)?;
        }
        // next to nothing when no page is new
        sync_dir(&self.dir.join("history"))?;
        if self.key_changed
            && let Some(k) = self.sealer.stored_key()
        {
            replace(&key_file(&self.dir, self.sealer.salt()), k)?;
            sync_dir(&self.dir)?;
        }
        Ok(replace(&self.dir.join("state.hearth"), state)?)
    }

    /// One that cannot be removed now is at the next start.
    fn remove_pages<'a>(&self, ids: impl IntoIterator<Item = &'a PageId>) {
        for id in ids {
            let _ = cut::step().and_then(|()| std::fs::remove_file(page_file(&self.dir, id)));
        }
    }

    /// Save what changed (synchronously, off the async workers' budget).
    pub fn persist(
        &mut self,
        st: &mut State,
        _notify: &tokio::sync::mpsc::UnboundedSender<crate::engine::Internal>,
    ) -> Persist {
        Persist::Done(tokio::task::block_in_place(|| self.save(st)))
    }

    /// Only saves that are [`Persist::Pending`] end later.
    pub fn save_ended(&mut self, _ok: bool) {}
}
