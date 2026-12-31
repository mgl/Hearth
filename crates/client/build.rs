// `native_audio`: voice in calls, on threads of ours — the `voice` feature.
// The browser build gets its audio from Web APIs instead.
// `sound_devices`: on the devices of the computer, opened here (cpal) — the
// `audio` feature.
// `native_video`: the same for cameras, screens and their codec.
// `native_player`: the same for the videos and sounds of messages.
fn main() {
    println!(
        "cargo::rustc-check-cfg=cfg(native_audio, native_video, sound_devices, native_player)"
    );
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    if std::env::var_os("CARGO_FEATURE_VOICE").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_audio");
    }
    if std::env::var_os("CARGO_FEATURE_AUDIO").is_some() && !wasm {
        println!("cargo::rustc-cfg=sound_devices");
    }
    if std::env::var_os("CARGO_FEATURE_VIDEO").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_video");
    }
    if std::env::var_os("CARGO_FEATURE_PLAYER").is_some() && !wasm {
        println!("cargo::rustc-cfg=native_player");
    }
}
