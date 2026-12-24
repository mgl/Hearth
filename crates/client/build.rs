// `native_audio`: real audio I/O (cpal + libopus) — the `audio` feature on
// desktop targets. The browser build gets its audio from Web APIs instead.
// `native_video`: the same for cameras, screens and their codec.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(native_audio, native_video)");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    if std::env::var_os("CARGO_FEATURE_AUDIO").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_audio");
    }
    if std::env::var_os("CARGO_FEATURE_VIDEO").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_video");
    }
}
