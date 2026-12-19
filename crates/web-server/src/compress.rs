//! Brotli and gzip copies of the build's files (`file.br`, `file.gz`), at
//! maximum compression: done once per build, it saves every visitor about
//! three quarters of the download. Also usable for any host that serves
//! precompressed files (Caddy `precompressed`, nginx `brotli_static`).

use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Files worth compressing (the rest, images and fonts, already are).
pub const EXTENSIONS: &[&str] = &["wasm", "js", "mjs", "html", "json", "css", "svg"];

pub fn brotli(data: &[u8]) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 24,
        size_hint: data.len(),
        ..Default::default()
    };
    let mut out = Vec::with_capacity(data.len() / 3);
    brotli::BrotliCompress(&mut &data[..], &mut out, &params).expect("in-memory brotli");
    out
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(
        Vec::with_capacity(data.len() / 3),
        flate2::Compression::best(),
    );
    e.write_all(data).expect("in-memory gzip");
    e.finish().expect("in-memory gzip")
}

pub fn compressible(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e))
}

/// Compress the compressible files directly in each directory, in parallel.
/// Returns (raw bytes, brotli bytes).
pub fn dirs(dirs: &[PathBuf]) -> Result<(u64, u64)> {
    let mut files = Vec::new();
    for d in dirs {
        for e in std::fs::read_dir(d).with_context(|| d.display().to_string())? {
            let p = e?.path();
            if p.is_file() && compressible(&p) {
                files.push(p);
            }
        }
    }
    let results: Vec<Result<(u64, u64)>> = std::thread::scope(|s| {
        let jobs: Vec<_> = files
            .iter()
            .map(|f| {
                s.spawn(move || -> Result<(u64, u64)> {
                    let data = std::fs::read(f).with_context(|| f.display().to_string())?;
                    let br = brotli(&data);
                    std::fs::write(with_suffix(f, "br"), &br)?;
                    std::fs::write(with_suffix(f, "gz"), gzip(&data))?;
                    Ok((data.len() as u64, br.len() as u64))
                })
            })
            .collect();
        jobs.into_iter()
            .map(|j| j.join().expect("compressor"))
            .collect()
    });
    results
        .into_iter()
        .try_fold((0, 0), |(a, b), r| r.map(|(x, y)| (a + x, b + y)))
}

pub fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".");
    s.push(suffix);
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn round_trips() {
        let data: Vec<u8> = (0..100_000u32)
            .flat_map(|i| (i % 251).to_le_bytes())
            .collect();
        let br = brotli(&data);
        let mut back = Vec::new();
        brotli::BrotliDecompress(&mut &br[..], &mut back).unwrap();
        assert_eq!(back, data);
        assert!(br.len() < data.len() / 4);
        let gz = gzip(&data);
        let mut back = Vec::new();
        flate2::read::GzDecoder::new(&gz[..])
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn picks_text_and_wasm_only() {
        assert!(compressible(Path::new("a/hearth_app_bg.wasm")));
        assert!(compressible(Path::new("index.html")));
        assert!(!compressible(Path::new("index.html.br")));
        assert!(!compressible(Path::new("logo.png")));
        assert_eq!(
            with_suffix(Path::new("x/a.js"), "gz"),
            PathBuf::from("x/a.js.gz")
        );
    }
}
