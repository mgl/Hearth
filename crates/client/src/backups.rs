//! The file that holds the backups of all the profiles of someone, one after
//! the other, each sealed on its own with the same passphrase. That of a
//! single profile is its backup as it is.

/// Not the start of a backup, which is that of a state.
const MAGIC: &[u8; 8] = b"HEARTHS\x01";

/// One file for these backups ([`crate::Event::Backup`]).
pub fn join_backups(mut backups: Vec<Vec<u8>>) -> Vec<u8> {
    if backups.len() == 1 {
        return backups.remove(0);
    }
    let mut file = MAGIC.to_vec();
    for b in backups {
        file.extend((b.len() as u64).to_le_bytes());
        file.extend(b);
    }
    file
}

/// The backups in a file, one for each profile. What is no such file is left
/// whole, for [`crate::Command::Restore`] to say what is wrong with it.
pub fn split_backup(file: Vec<u8>) -> Vec<Vec<u8>> {
    split(&file).unwrap_or_else(|| vec![file])
}

fn split(file: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut rest = file.strip_prefix(MAGIC)?;
    let mut backups = Vec::new();
    while !rest.is_empty() {
        let (len, after) = rest.split_first_chunk()?;
        let len = u64::from_le_bytes(*len).try_into().ok()?;
        let (backup, after) = after.split_at_checked(len)?;
        backups.push(backup.to_vec());
        rest = after;
    }
    (!backups.is_empty()).then_some(backups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_gives_back_the_backups_it_was_made_of() {
        let all = [b"one".to_vec(), Vec::new(), vec![7; 300]];
        let file = join_backups(all.to_vec());
        assert_eq!(split_backup(file.clone()), all);
        assert_eq!(join_backups(vec![b"one".to_vec()]), b"one");
        // that of one profile, and files cut short
        let nothing = join_backups(Vec::new());
        for whole in [b"one", &file[..file.len() - 1], &file[..12], &nothing] {
            assert_eq!(split_backup(whole.to_vec()), [whole]);
        }
    }
}
