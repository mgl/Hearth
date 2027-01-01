//! Discord names everything with a number that holds a date. Those given here
//! come from the addresses of Hearth: the same after a restart.

use hearth_crypto::prims::sha256;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;

/// The first millisecond of 2015.
const EPOCH: u64 = 1_420_070_400_000;
/// Messages whose number is known, at most.
const MESSAGES: usize = 20_000;

pub struct Ids {
    numbers: HashMap<String, u64>,
    addresses: HashMap<u64, String>,
    messages: VecDeque<u64>,
    /// Where those of the bot's messages are kept: a program may come back to
    /// one long after.
    file: PathBuf,
}

impl Ids {
    pub fn open(file: PathBuf) -> Self {
        let mut ids = Self {
            numbers: HashMap::new(),
            addresses: HashMap::new(),
            messages: VecDeque::new(),
            file,
        };
        let text = std::fs::read_to_string(&ids.file).unwrap_or_default();
        let lines: Vec<_> = text.lines().collect();
        for line in &lines[lines.len().saturating_sub(MESSAGES / 2)..] {
            if let Some((n, address)) = line.split_once(' ')
                && let Ok(n) = n.parse()
            {
                ids.note(n, address);
            }
        }
        if lines.len() > MESSAGES / 2 {
            let kept = ids.messages.iter();
            let kept = kept.map(|n| format!("{n} {}\n", ids.addresses[n]));
            let _ = std::fs::write(&ids.file, kept.collect::<String>());
        }
        ids
    }

    fn note(&mut self, n: u64, address: &str) {
        self.numbers.insert(address.into(), n);
        self.addresses.insert(n, address.into());
        self.messages.push_back(n);
        if self.messages.len() > MESSAGES
            && let Some(old) = self.messages.pop_front()
            && let Some(address) = self.addresses.remove(&old)
        {
            self.numbers.remove(&address);
        }
    }

    /// Of a person, a group, a channel, a role: something that lasts.
    pub fn of(&mut self, address: &str) -> u64 {
        if let Some(n) = self.numbers.get(address) {
            return *n;
        }
        let hash = sha256(&[address.as_bytes()]);
        let n = u64::from_le_bytes(hash[..8].try_into().expect("8 bytes"));
        // dated from the first years of Discord
        let n = (n >> 5).max(1 << 22);
        self.numbers.insert(address.into(), n);
        self.addresses.insert(n, address.into());
        n
    }

    /// Of a message of this time, in milliseconds since 1970. `ours`: one of
    /// the bot's.
    pub fn message(&mut self, address: &str, time: u64, ours: bool) -> u64 {
        if let Some(n) = self.numbers.get(address) {
            return *n;
        }
        let hash = sha256(&[address.as_bytes()]);
        let low = u64::from_le_bytes(hash[..8].try_into().expect("8 bytes")) >> 42;
        let n = time.saturating_sub(EPOCH) << 22 | low;
        self.note(n, address);
        if ours {
            let mut open = std::fs::OpenOptions::new();
            let file = open.create(true).append(true).open(&self.file);
            if let Err(e) = file.and_then(|mut f| writeln!(f, "{n} {address}")) {
                tracing::warn!("cannot write {}: {e}", self.file.display());
            }
        }
        n
    }

    pub fn known(&self, address: &str) -> Option<u64> {
        self.numbers.get(address).copied()
    }

    pub fn address(&self, n: u64) -> Option<&str> {
        self.addresses.get(&n).map(String::as_str)
    }
}

/// When something of this number was made, in milliseconds since 1970.
pub fn time_of(n: u64) -> u64 {
    (n >> 22) + EPOCH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_the_same_after_a_restart() {
        let file = std::env::temp_dir().join(format!("hearth-ids-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut ids = Ids::open(file.clone());
        let now = 1_800_000_000_123;
        let (ann, ours) = (ids.of("ann"), ids.message("g#1", now, true));
        let theirs = ids.message("g#2", now, false);
        assert_eq!(time_of(ours), now);
        assert!(ours != theirs && ids.message("g#3", now + 1, false) > ours);
        // from 2015 to the years 2030
        assert!((EPOCH..EPOCH + (1 << 38)).contains(&time_of(ann)));

        let mut ids = Ids::open(file.clone());
        assert_eq!(ids.of("ann"), ann);
        assert_eq!(ids.address(ours), Some("g#1"));
        assert_eq!(ids.message("g#1", 0, true), ours);
        assert_eq!(ids.known("g#2"), None);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn old_messages_are_forgotten() {
        let file = std::env::temp_dir().join(format!("hearth-old-{}", std::process::id()));
        let lines = (0..MESSAGES).map(|n| format!("{} g#{n}\n", n + 1));
        std::fs::write(&file, lines.collect::<String>()).unwrap();
        let mut ids = Ids::open(file.clone());
        assert_eq!(ids.messages.len(), MESSAGES / 2);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept.lines().count(), MESSAGES / 2);
        assert_eq!(
            kept.lines().last().unwrap(),
            format!("{MESSAGES} g#{}", MESSAGES - 1)
        );
        for n in 0..MESSAGES {
            ids.message(&format!("h#{n}"), n as u64, false);
        }
        assert_eq!(ids.messages.len(), MESSAGES);
        assert_eq!(ids.known(&format!("g#{}", MESSAGES - 1)), None);
        std::fs::remove_file(&file).unwrap();
    }
}
