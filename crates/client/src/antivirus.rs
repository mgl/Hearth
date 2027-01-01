//! What the antivirus of this computer says of a file, before it is put where
//! the user wanted it. Windows has one interface for all of them, AMSI, and
//! nothing leaves this computer because of us.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Whether a file saved can be looked at here.
pub const AVAILABLE: bool = cfg!(windows);

/// Largest file looked at: it is read whole, and the user waits.
pub const MAX_SCAN: u64 = 256 << 20;

/// Largest file whose clean answer is believed. Above it, the antivirus of
/// Windows still finds a virus in an archive, but answers for other files
/// faster than it could read them (measured on Windows; written nowhere).
pub const MAX_SURE: u64 = 128 << 20;

/// How the look at a file goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scan {
    Started,
    /// Nothing known was found in it.
    Clean,
    /// Nobody looked at it, or maybe not at all of it, and it was saved.
    Missed(Why),
    /// The antivirus refused it: it was not saved there.
    Virus(PathBuf),
}

/// Why nobody can say that a file is clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// It is larger than [`MAX_SCAN`].
    Large,
    /// Nothing was found, but it is larger than [`MAX_SURE`].
    Unsure,
    /// No antivirus answered.
    NoAnswer,
}

/// What the antivirus answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Clean,
    Virus,
    Missed(Why),
}

/// Looks at the file that is there, and that will have that name.
pub type Scanner = fn(&Path, &str) -> Answer;

/// What looks at files here; not for an async task.
pub fn scan(path: &Path, name: &str) -> Answer {
    let len = std::fs::metadata(path).map_or(1, |m| m.len());
    if let Some(answer) = by_size(len) {
        return answer;
    }
    match std::fs::read(path) {
        Ok(data) => believed(system::scan(&data, name), len),
        Err(e) => unread(&e),
    }
}

fn by_size(len: u64) -> Option<Answer> {
    match len {
        // it has nothing to hide, and the interface refuses it
        0 => Some(Answer::Clean),
        1..=MAX_SCAN => None,
        _ => Some(Answer::Missed(Why::Large)),
    }
}

/// What an answer is worth for a file of that size.
fn believed(answer: Answer, len: u64) -> Answer {
    match answer {
        Answer::Clean if len > MAX_SURE => Answer::Missed(Why::Unsure),
        answer => answer,
    }
}

/// What it means that a file just written cannot be read.
fn unread(e: &std::io::Error) -> Answer {
    match e.raw_os_error() {
        // ERROR_VIRUS_INFECTED and ERROR_VIRUS_DELETED of Windows: the
        // antivirus was faster, and keeps it from being read
        Some(225 | 226) => Answer::Virus,
        _ => {
            tracing::warn!("antivirus: the file cannot be read: {e}");
            Answer::Missed(Why::NoAnswer)
        }
    }
}

/// What a number of AMSI means: from 32768 on, a virus, and from 16384 to
/// 20479, something that the administrator of the computer forbids.
#[cfg_attr(not(windows), allow(dead_code))]
fn means(result: i32) -> Answer {
    match result {
        32768.. | 16384..=20479 => Answer::Virus,
        _ => Answer::Clean,
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "calls AMSI")]
#[path = "antivirus/amsi.rs"]
mod system;

#[cfg(not(windows))]
mod system {
    pub fn scan(_: &[u8], _: &str) -> super::Answer {
        super::Answer::Missed(super::Why::NoAnswer)
    }
}

/// Where VirusTotal says what 70 antiviruses think of a file, if someone gave
/// it that file before: its address holds the fingerprint of the file.
pub fn virus_total(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = hearth_proto::hex(&Sha256::digest(data));
    format!("https://www.virustotal.com/gui/file/{hash}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_the_antivirus_are_read() {
        for clean in [0, 1, 16383, 20480, 32767] {
            assert_eq!(means(clean), Answer::Clean, "{clean}");
        }
        for virus in [16384, 20479, 32768, 40000, i32::MAX] {
            assert_eq!(means(virus), Answer::Virus, "{virus}");
        }
        for (code, answer) in [
            (224, Answer::Missed(Why::NoAnswer)),
            (225, Answer::Virus),
            (226, Answer::Virus),
        ] {
            assert_eq!(unread(&std::io::Error::from_raw_os_error(code)), answer);
        }
    }

    #[test]
    fn a_large_file_is_not_said_to_be_clean() {
        let (most, unsure) = (128 << 20, Answer::Missed(Why::Unsure));
        assert_eq!(believed(Answer::Clean, most), Answer::Clean);
        assert_eq!(believed(Answer::Clean, most + 1), unsure);
        assert_eq!(believed(Answer::Virus, most + 1), Answer::Virus);
        let silent = Answer::Missed(Why::NoAnswer);
        assert_eq!(believed(silent, most + 1), silent);
    }

    #[test]
    fn a_file_that_nobody_can_look_at_is_told() {
        let dir = std::env::temp_dir().join(format!("hearth-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.join("a");
        assert_eq!(scan(&at, "a"), Answer::Missed(Why::NoAnswer), "not there");
        let file = std::fs::File::create(&at).unwrap();
        assert_eq!(scan(&at, "a"), Answer::Clean, "empty");
        assert_eq!((MAX_SCAN, by_size(MAX_SCAN)), (268_435_456, None));
        file.set_len(MAX_SCAN + 1).unwrap();
        assert_eq!(scan(&at, "a"), Answer::Missed(Why::Large));
        // whether there is an antivirus or not, it says nothing bad of this
        std::fs::write(&at, "hello").unwrap();
        assert_ne!(scan(&at, "a"), Answer::Virus);
        #[cfg(not(windows))]
        assert_eq!(scan(&at, "a"), Answer::Missed(Why::NoAnswer));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_page_of_a_file_is_named_by_its_fingerprint() {
        assert_eq!(
            virus_total(b"abc"),
            "https://www.virustotal.com/gui/file/\
             ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
