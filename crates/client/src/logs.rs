//! What the desktop app writes about itself: on its standard error, which
//! few people ever see, and in `logs/clos.log` of the profile folder, to
//! find out later what went wrong.
//!
//! The file is not encrypted, and is made to be sent to someone who helps:
//! nothing logged may hold a message, a name, an ID, a link, a key or a
//! password. Nothing sends it anywhere.

use parking_lot::Mutex;
use std::fs::File;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, fmt, reload};

const NAME: &str = "clos.log";
/// What was in the file before it was full.
const BEFORE: &str = "clos.old.log";
/// A file is full at 2 MiB: the two hold weeks, or a few hours in detail.
const FULL: u64 = 2_097_152;

// at start, gpui-component looks for a font that cannot exist
const USUAL: &str = "warn,clos=info,gpui::text_system=error";
const DETAILED: &str = "warn,clos=debug,gpui::text_system=error";

static LOG: Mutex<Option<Log>> = Mutex::new(None);
static LEVEL: OnceLock<reload::Handle<EnvFilter, Registry>> = OnceLock::new();
static IN_DETAIL: AtomicBool = AtomicBool::new(false);

/// The file, and what is in it.
struct Log {
    dir: PathBuf,
    file: File,
    len: u64,
    full: u64,
}

impl Log {
    fn open(dir: &Path, full: u64) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut options = File::options();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(dir.join(NAME))?;
        Ok(Self {
            len: file.metadata()?.len(),
            dir: dir.into(),
            file,
            full,
        })
    }

    fn write(&mut self, line: &[u8]) -> io::Result<()> {
        if self.len >= self.full {
            std::fs::rename(self.dir.join(NAME), self.dir.join(BEFORE))?;
            *self = Self::open(&self.dir, self.full)?;
        }
        self.file.write_all(line)?;
        self.len += line.len() as u64;
        Ok(())
    }
}

/// Writes in [`LOG`]. The app goes on without: a full disk is told elsewhere.
struct ToFile;

impl Write for ToFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if let Some(log) = &mut *LOG.lock() {
            let _ = log.write(line);
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Log on the standard error, as `RUST_LOG` says if it is set, and later in
/// the file too ([`keep`]). A panic is logged like the rest.
pub fn start() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| USUAL.into());
    let (filter, level) = reload::Layer::new(filter);
    let started = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(io::stderr))
        .with(fmt::layer().with_ansi(false).with_writer(|| ToFile))
        .try_init();
    if started.is_err() {
        return;
    }
    let _ = LEVEL.set(level);
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        tracing::error!("{}", describe(info));
    }));
}

/// Where the app panicked, and why if that is always the same text: one made
/// at that moment may quote a message.
fn describe(info: &PanicHookInfo<'_>) -> String {
    let place = info.location().map_or_default(ToString::to_string);
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("unnamed");
    let why = info.payload().downcast_ref::<&str>();
    let why = why.map_or_default(|w| format!(": {w}"));
    format!("panic in thread {thread} at {place}{why}")
}

/// Log in the profile folder `data` from now on, once no other app runs on
/// it.
pub fn keep(data: &Path) {
    match Log::open(&data.join("logs"), FULL) {
        Ok(log) => *LOG.lock() = Some(log),
        Err(e) => return tracing::warn!("no log file: {e}"),
    }
    tracing::info!(
        "Clos {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

/// Let go of the file, which is about to be deleted.
pub fn stop() {
    *LOG.lock() = None;
}

/// The file, if there is one.
pub fn file() -> Option<PathBuf> {
    LOG.lock().as_ref().map(|log| log.dir.join(NAME))
}

/// Whether the log is a detailed one: until the app stops.
pub fn detailed() -> bool {
    IN_DETAIL.load(Relaxed)
}

pub fn set_detailed(on: bool) {
    let filter = if on { DETAILED } else { USUAL };
    if LEVEL.get().is_some_and(|l| l.reload(filter).is_ok()) {
        IN_DETAIL.store(on, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_file_makes_room_for_another() {
        let id = u64::from_le_bytes(clos_crypto::prims::random());
        let dir = std::env::temp_dir().join(format!("clos-logs-{id:x}"));
        let read = |name| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let mut log = Log::open(&dir, 8).unwrap();
        log.write(b"one\n").unwrap();
        // as after a restart
        let mut log = Log::open(&dir, 8).unwrap();
        log.write(b"two\n").unwrap();
        assert_eq!(
            (read(BEFORE), read(NAME)),
            (String::new(), "one\ntwo\n".into())
        );
        for line in ["three\n", "four\n"] {
            log.write(line.as_bytes()).unwrap();
        }
        assert_eq!(read(BEFORE), "one\ntwo\n");
        assert_eq!(read(NAME), "three\nfour\n");
        log.write(b"five\n").unwrap();
        assert_eq!(read(BEFORE), "three\nfour\n");
        assert_eq!(read(NAME), "five\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(NAME)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stopped_log_lets_go_of_its_file() {
        let id = u64::from_le_bytes(clos_crypto::prims::random());
        let dir = std::env::temp_dir().join(format!("clos-logs-{id:x}"));
        keep(&dir);
        assert_eq!(file(), Some(dir.join("logs").join(NAME)));
        stop();
        assert_eq!(file(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
