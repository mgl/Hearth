//! What is sent: bytes in memory, or a file on disk that is read as it goes.

use super::sniff;
use crate::api::MAX_IN_MEMORY;
use crate::photo;
use crate::rt;
use crate::text::{Text, text};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// Files from disk up to this size are read at once, and stay in memory as
/// those that the app gives as bytes do.
const AT_ONCE: u64 = 16 << 20;
/// The start of a file, that tells its type and the size of a picture.
const HEAD: u64 = 1 << 20;

#[derive(Clone)]
pub enum Source {
    Memory(Arc<Vec<u8>>),
    Disk { file: Arc<Mutex<File>>, size: u64 },
}

impl Source {
    pub fn size(&self) -> u64 {
        match self {
            Self::Memory(data) => data.len() as u64,
            Self::Disk { size, .. } => *size,
        }
    }

    /// The `len` bytes from `offset`.
    pub async fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, Text> {
        match self {
            Self::Memory(data) => Ok(data[offset as usize..][..len].to_vec()),
            Self::Disk { file, .. } => {
                let file = file.clone();
                let read = move || {
                    let (mut file, mut data) = (file.lock(), vec![0; len]);
                    file.seek(SeekFrom::Start(offset))?;
                    file.read_exact(&mut data)?;
                    Ok(data)
                };
                let read: io::Result<_> = rt::blocking(read).await;
                read.map_err(|e| text!("The file cannot be read: %{error}.", error = e))
            }
        }
    }
}

/// A file on disk as it was when the user chose it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnDisk {
    path: String,
    size: u64,
    /// In nanoseconds since 1970.
    modified: u128,
}

impl OnDisk {
    fn of(path: &Path) -> io::Result<Option<Self>> {
        let meta = std::fs::metadata(path)?;
        let since = |t: std::time::SystemTime| t.duration_since(UNIX_EPOCH).ok();
        // one that has no name in Unicode cannot be found again
        Ok(path.to_str().map(|path| Self {
            path: path.into(),
            size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(since)
                .map_or(0, |t| t.as_nanos()),
        }))
    }

    /// Whether it is still the same. What a file becomes while it is sent
    /// must not be mixed with what it was.
    pub async fn unchanged(&self) -> Result<(), Text> {
        let was = self.clone();
        match rt::blocking(move || Self::of(Path::new(&was.path))).await {
            Ok(now) if now.as_ref() == Some(self) => Ok(()),
            Ok(_) => Err(text!("The file changed while it was being sent.")),
            Err(e) => Err(text!("The file cannot be read: %{error}.", error = e)),
        }
    }
}

/// A file to send.
#[derive(Clone)]
pub struct OutFile {
    pub name: String,
    pub mime: String,
    pub dims: Option<(u32, u32)>,
    pub source: Source,
    /// Where it is, to go on after a restart.
    pub on_disk: Option<OnDisk>,
    /// Whether a photo stays as it is ([`crate::photo`]).
    pub original: bool,
}

impl OutFile {
    pub fn from_bytes(name: &str, data: Vec<u8>) -> Self {
        let name = super::clean_name(name);
        let (mime, dims) = sniff(&name, &data);
        Self {
            name,
            mime,
            dims,
            source: Source::Memory(Arc::new(data)),
            on_disk: None,
            original: true,
        }
    }

    /// The same, but a photo without what it hides, and not too large. It
    /// takes a moment.
    pub fn lighter(name: &str, data: Vec<u8>) -> Result<Self, Text> {
        let name = super::clean_name(name);
        let light = photo::lighten(name.clone(), data).ok_or_else(|| {
            text!(
                "The hidden information of %{name} cannot be removed. Send the original, or a \
                 screenshot of it.",
                name = name
            )
        });
        let (name, data) = light?;
        Ok(Self {
            original: false,
            ..Self::from_bytes(&name, data)
        })
    }

    fn open(path: &Path, original: bool) -> io::Result<Result<Self, Text>> {
        // before it is opened: Windows refuses to open a folder
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::other("it is not a file"));
        }
        let mut file = File::open(path)?;
        let (size, on_disk) = (file.metadata()?.len(), OnDisk::of(path)?);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let at_once = size <= AT_ONCE;
        let read = if at_once { AT_ONCE } else { HEAD };
        let mut head = Vec::new();
        file.by_ref().take(read).read_to_end(&mut head)?;
        if !original && size <= MAX_IN_MEMORY && photo::is_photo(&head) {
            file.take(MAX_IN_MEMORY).read_to_end(&mut head)?;
            let light = Self::lighter(&name, head);
            return Ok(light.map(|out| Self { on_disk, ..out }));
        }
        let mut out = Self::from_bytes(&name, head);
        if !at_once {
            let file = Arc::new(Mutex::new(file));
            out.source = Source::Disk { file, size };
        }
        out.on_disk = on_disk;
        out.original = original;
        Ok(Ok(out))
    }

    /// The file at `path`, or why it cannot be sent. Unless this is to be the
    /// `original`, a photo is made lighter.
    pub async fn at(path: PathBuf, original: bool) -> Result<Self, Text> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = super::clean_name(&name);
        let open = rt::blocking(move || Self::open(&path, original)).await;
        open.map_err(|e| text!("Could not read %{name}: %{error}.", name = name, error = e))?
    }

    /// The file that was being sent, if it is still the same.
    pub async fn again(was: OnDisk, original: bool) -> Result<Self, Text> {
        let out = Self::at(PathBuf::from(&was.path), original).await?;
        match out.on_disk.as_ref() == Some(&was) {
            true => Ok(out),
            false => Err(text!("The file changed while it was being sent.")),
        }
    }
}
