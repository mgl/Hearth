// `native_audio`: real audio I/O (cpal + libopus) — the `audio` feature on
// desktop targets. The browser build gets its audio from Web APIs instead.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(native_audio)");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    if std::env::var_os("CARGO_FEATURE_AUDIO").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_audio");
    }
}
