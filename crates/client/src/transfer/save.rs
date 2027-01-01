//! Files saved straight to disk, in a file beside the one the user chose
//! until all of it is there.

use super::source::Source;
use super::{Backoff, Net, PART, Progress, disk, download, hex};
use crate::antivirus::{Answer, Scan, Scanner};
use crate::api::MsgId;
use crate::content::FileRef;
use crate::rt::{self, Instant};
use crate::text::{Text, text};
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Where the file of message `id` is until it is whole.
pub fn partial(to: &Path, id: &MsgId) -> PathBuf {
    to.with_file_name(format!("hearth-{}.part", hex(id)))
}

/// The end of a file under way.
pub struct Partial(Arc<File>);

impl Partial {
    /// Open the file at `path`, and return it with the parts it has.
    fn open(path: &Path, again: bool) -> io::Result<(Self, u64)> {
        let mut options = File::options();
        let mut file = options
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        // the next part is only started once one is safely on disk: after a
        // power cut, the last one may have holes
        let parts = match again {
            true => file.metadata()?.len().saturating_sub(1) / PART,
            false => 0,
        };
        file.set_len(parts * PART)?;
        file.seek(SeekFrom::End(0))?;
        Ok((Self(Arc::new(file)), parts))
    }

    async fn with(
        &self,
        f: impl FnOnce(&File) -> io::Result<()> + Send + 'static,
    ) -> Result<(), Text> {
        let file = self.0.clone();
        let done = rt::blocking(move || f(&file)).await;
        done.map_err(|e| text!("The file cannot be saved: %{error}.", error = e))
    }

    pub async fn write(&self, data: Vec<u8>) -> Result<(), Text> {
        self.with(move |mut f| f.write_all(&data)).await
    }

    /// Have what was written survive a power cut.
    pub async fn sync(&self) -> Result<(), Text> {
        self.with(File::sync_all).await
    }
}

/// Where a file to save is.
pub enum Origin {
    Here(Source),
    Relay(FileRef),
}

/// Save a file as `to`, on from where it stopped.
pub async fn save(
    net: &Net,
    cache: Option<PathBuf>,
    origin: Origin,
    to: PathBuf,
    id: MsgId,
    scanner: Option<Scanner>,
    progress: &mut Progress,
) -> Result<Option<Scan>, Text> {
    let part = partial(&to, &id);
    let filled = fill(net, cache, origin, part.clone(), progress).await;
    let scan = match scanner.filter(|_| filled.is_ok()) {
        Some(scanner) => {
            progress.scans();
            Some(look(scanner, part.clone(), to.clone()).await)
        }
        None => None,
    };
    if matches!(scan, Some(Scan::Virus(_))) {
        // or the antivirus took it away
        let _ = rt::blocking(move || std::fs::remove_file(part)).await;
        return Ok(scan);
    }
    let done = rt::blocking(move || {
        filled?;
        #[cfg(windows)]
        mark(&part);
        std::fs::rename(&part, &to)
            .inspect_err(|_| drop(std::fs::remove_file(&part)))
            .map_err(|e| text!("The file cannot be saved: %{error}.", error = e))
    });
    done.await.map(|()| scan)
}

/// For how long the user sees at least that a file is looked at: less would
/// only blink.
const LOOK: Duration = Duration::from_millis(700);

/// What the antivirus says of the file at `part`, which will be `to`.
async fn look(scanner: Scanner, part: PathBuf, to: PathBuf) -> Scan {
    let start = Instant::now();
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let name = name.into_owned();
    let answer = rt::blocking(move || scanner(&part, &name)).await;
    rt::sleep(LOOK.saturating_sub(start.elapsed())).await;
    match answer {
        Answer::Clean => Scan::Clean,
        Answer::Missed(why) => Scan::Missed(why),
        Answer::Virus => Scan::Virus(to),
    }
}

/// Say that a file comes from the internet, as browsers do: Windows then warns
/// before it runs it, and Office opens it without its macros.
#[cfg(windows)]
fn mark(path: &Path) {
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    // a disk that is not NTFS takes none
    if let Err(e) = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n") {
        tracing::debug!("no mark on the file saved: {e}");
    }
}

async fn fill(
    net: &Net,
    cache: Option<PathBuf>,
    origin: Origin,
    path: PathBuf,
    progress: &mut Progress,
) -> Result<(), Text> {
    let origin = match origin {
        Origin::Relay(f) => match disk::read(cache, f.clone()).await {
            Some(data) => Origin::Here(Source::Memory(Arc::new(data))),
            None => Origin::Relay(f),
        },
        here => here,
    };
    let (again, at) = (matches!(origin, Origin::Relay(_)), path.clone());
    let open = rt::blocking(move || Partial::open(&at, again)).await;
    let (file, parts) =
        open.map_err(|e| text!("The file cannot be saved: %{error}.", error = e))?;
    let filled = match &origin {
        Origin::Relay(f) => {
            // the user waits for it as long as it takes
            let mut backoff = Backoff::new(true);
            let mut parts = parts as usize..f.parts.len();
            loop {
                let Some(n) = parts.next() else { break Ok(()) };
                let mut to = super::Sink::Disk(&file);
                let part = download(net, f, n, &mut to, &mut backoff, progress).await;
                if let Err(e) = part.and(file.sync().await) {
                    break Err(e);
                }
            }
        }
        Origin::Here(source) => copy(source, &file, progress).await,
    };
    if filled.is_err() {
        // it takes room, and nothing will complete it
        let _ = rt::blocking(move || std::fs::remove_file(path)).await;
    }
    filled
}

async fn copy(source: &Source, to: &Partial, progress: &mut Progress) -> Result<(), Text> {
    let (size, step) = (source.size(), 1 << 20);
    let mut done = 0;
    while done < size {
        let len = step.min(size - done);
        to.write(source.read(done, len as usize).await?).await?;
        done += len;
        progress.report(done);
    }
    to.sync().await
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_mark_stays_with_the_file() {
        let name = |end: &str| format!("hearth-mark-{}{end}", std::process::id());
        let (part, to) = [".part", ".exe"]
            .map(|e| std::env::temp_dir().join(name(e)))
            .into();
        std::fs::write(&part, "a program").unwrap();
        mark(&part);
        std::fs::rename(&part, &to).unwrap();
        let mut stream = to.clone().into_os_string();
        stream.push(":Zone.Identifier");
        let read = std::fs::read_to_string(stream).unwrap();
        assert!(read.contains("ZoneId=3"));
        assert_eq!(std::fs::read(&to).unwrap(), b"a program");
        std::fs::remove_file(&to).unwrap();
    }
}
