//! On wasm32, compile libopus 1.6.1 (float, DRED, OSCE, deep PLC) from the
//! sources bundled with `opusic-sys`, the crate the desktop build already links,
//! so both builds run the very same codec version. Native builds link
//! `opusic-sys` directly and skip all of this.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-env-changed=HEARTH_OPUS_SRC");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        return;
    }
    let opus = opus_source();
    let mut files: Vec<PathBuf> = Vec::new();
    for (mk, vars) in [
        (
            "opus_sources.mk",
            &["OPUS_SOURCES", "OPUS_SOURCES_FLOAT"][..],
        ),
        ("celt_sources.mk", &["CELT_SOURCES"]),
        ("silk_sources.mk", &["SILK_SOURCES", "SILK_SOURCES_FLOAT"]),
        (
            "lpcnet_sources.mk",
            &["DEEP_PLC_SOURCES", "DRED_SOURCES", "OSCE_SOURCES"],
        ),
    ] {
        let text = std::fs::read_to_string(opus.join(mk))
            .unwrap_or_else(|e| panic!("{}: {e}", opus.join(mk).display()));
        for v in vars {
            files.extend(mk_list(&text, v).into_iter().map(|f| opus.join(f)));
        }
    }
    // multistream / projection are not used by Hearth
    files.retain(|f| {
        let n = f.file_name().unwrap().to_string_lossy();
        !(n.starts_with("opus_multistream")
            || n.starts_with("opus_projection")
            || n == "mapping_matrix.c")
    });
    files.dedup();

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut b = cc::Build::new();
    b.compiler("clang")
        .archiver("llvm-ar")
        .target("wasm32-unknown-unknown")
        .opt_level(3)
        .debug(false)
        .warnings(false)
        .include(manifest.join("csrc/include"))
        .include(opus.join("include"))
        .include(&opus)
        .include(opus.join("celt"))
        .include(opus.join("silk"))
        .include(opus.join("silk/float"))
        .include(opus.join("dnn"))
        .flag("-msimd128")
        .flag("-fno-math-errno")
        .flag("-fno-stack-protector")
        .define("OPUS_BUILD", None)
        .define("VAR_ARRAYS", None)
        .define("FLOAT_APPROX", None)
        .define("HAVE_LRINT", None)
        .define("HAVE_LRINTF", None)
        .define("DISABLE_DEBUG_FLOAT", None)
        .define("ENABLE_DEEP_PLC", None)
        .define("ENABLE_DRED", None)
        .define("ENABLE_OSCE", None)
        .define("ENABLE_OSCE_BWE", None)
        .define(
            "PACKAGE_VERSION",
            Some(format!("\"{}\"", version(&opus)).as_str()),
        )
        .files(&files)
        .file(manifest.join("csrc/shim.c"));
    b.compile("opus");
}

/// Files listed by `VAR = a.c \ b.c ...` in an automake fragment.
fn mk_list(text: &str, var: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let Some(rest) = l.strip_prefix(var) else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let mut cur = rest.to_string();
        loop {
            let cont = cur.trim_end().ends_with('\\');
            out.extend(
                cur.trim_end()
                    .trim_end_matches('\\')
                    .split_whitespace()
                    .map(str::to_owned),
            );
            if !cont {
                break;
            }
            match lines.next() {
                Some(n) => cur = n.to_string(),
                None => break,
            }
        }
        break;
    }
    assert!(!out.is_empty(), "no {var} in automake fragment");
    out
}

fn version(opus: &Path) -> String {
    std::fs::read_to_string(opus.join("package_version"))
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("PACKAGE_VERSION=")
                    .map(|v| v.trim_matches('"').to_owned())
            })
        })
        .unwrap_or_else(|| "unknown".into())
}

/// The libopus tree shipped inside the `opusic-sys` package pinned by the
/// workspace's `Cargo.lock` (the one the desktop build links), or
/// `HEARTH_OPUS_SRC`.
fn opus_source() -> PathBuf {
    if let Ok(p) = std::env::var("HEARTH_OPUS_SRC") {
        return PathBuf::from(p);
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let lock_path = manifest.join("../../Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock_path.display());
    let lock = std::fs::read_to_string(&lock_path).expect("Cargo.lock");
    let version = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"opusic-sys\""))
        .and_then(|p| {
            p.lines().find_map(|l| {
                l.strip_prefix("version = \"")
                    .map(|v| v.trim_end_matches('"').to_owned())
            })
        })
        .expect("opusic-sys in Cargo.lock");
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .expect("CARGO_HOME");
    let registry = home.join("registry/src");
    for entry in std::fs::read_dir(&registry).into_iter().flatten().flatten() {
        let dir = entry.path().join(format!("opusic-sys-{version}/opus"));
        if dir.join("opus_sources.mk").exists() {
            return dir;
        }
    }
    panic!(
        "libopus sources of opusic-sys {version} not found under {}: run `cargo fetch`, \
         or set HEARTH_OPUS_SRC to a libopus 1.6 tree",
        registry.display()
    )
}
