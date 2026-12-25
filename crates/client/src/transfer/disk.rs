//! Sealed copies of files on disk (desktop). Files are named after their
//! blob and sealed with their own key, so the cache is as private as the
//! relay's copy; the keys stay in the encrypted state.

use super::*;
use std::path::PathBuf;

/// Sealed files kept on disk (desktop).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const DISK_CACHE: u64 = 2 << 30;

#[cfg(not(target_arch = "wasm32"))]
fn path(dir: &std::path::Path, blob: &BlobId) -> PathBuf {
    dir.join(hex(blob))
}

pub async fn read(dir: Option<PathBuf>, f: FileRef) -> Option<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = dir?;
        tokio::task::spawn_blocking(move || {
            // not one that would not have been kept
            if f.size > MAX_IN_MEMORY {
                return None;
            }
            let sealed = std::fs::read(path(&dir, &f.id())).ok()?;
            let mut out = Vec::with_capacity(f.size as usize);
            let mut parts = sealed.chunks(sealed_size(PART) as usize);
            for (n, Part { key, .. }) in f.parts.iter().enumerate() {
                let (cipher, len) = cipher(key, f.size, n);
                out.extend(cipher.open_all(parts.next()?, len).ok()?);
            }
            Some(out)
        })
        .await
        .ok()
        .flatten()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (dir, f);
        None
    }
}

/// Seal and store a file, in the background.
pub fn write(dir: Option<PathBuf>, f: FileRef, data: Arc<Vec<u8>>) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = dir {
        tokio::task::spawn_blocking(move || {
            let mut sealed = Vec::with_capacity(data.len() + data.len() / 4000 + 16);
            for (n, Part { key, .. }) in f.parts.iter().enumerate() {
                let start = n * PART as usize;
                let (cipher, len) = cipher(key, f.size, n);
                sealed.extend(cipher.seal_all(&data[start..start + len as usize]));
            }
            let p = path(&dir, &f.id());
            let tmp = p.with_extension("tmp");
            let r = std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(&tmp, &sealed))
                .and_then(|()| std::fs::rename(&tmp, &p));
            if let Err(e) = r {
                tracing::debug!("could not cache a file: {e}");
                let _ = std::fs::remove_file(&tmp);
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (dir, f, data);
}

/// Delete cached files no message refers to any more, then the oldest
/// ones beyond [`DISK_CACHE`].
pub async fn prune(dir: Option<PathBuf>, keep: std::collections::HashSet<BlobId>) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = dir {
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                return;
            };
            let keep: std::collections::HashSet<String> = keep.iter().map(hex).collect();
            let mut kept = Vec::new();
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(meta) = e.metadata() else { continue };
                if keep.contains(&name) {
                    kept.push((meta.modified().ok(), meta.len(), e.path()));
                } else {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            kept.sort_by_key(|k| std::cmp::Reverse(k.0));
            let mut total = 0u64;
            for (_, len, p) in kept {
                total += len;
                if total > DISK_CACHE {
                    let _ = std::fs::remove_file(p);
                }
            }
        })
        .await;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (dir, keep);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn the_disk_cache_keeps_referenced_files_up_to_its_size() {
        let dir = std::env::temp_dir().join(format!("hearth-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t0 = std::time::SystemTime::now();
        // sparse files: sizes without the disk space
        let file = |b: u8, gib: u64, age: u64| {
            let f = std::fs::File::create(dir.join(disk_name(&[b; 16]))).unwrap();
            f.set_len(gib << 30).unwrap();
            f.set_modified(t0 - Duration::from_secs(age)).unwrap();
        };
        file(1, 1, 30); // oldest: over the limit
        file(2, 1, 20);
        file(3, 1, 10); // with 2, exactly the limit
        file(4, 0, 0); // no message refers to it
        let keep = [[1; 16], [2; 16], [3; 16]].into_iter().collect();
        prune(Some(dir.clone()), keep).await;
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [disk_name(&[2; 16]), disk_name(&[3; 16])]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn disk_name(b: &BlobId) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}
