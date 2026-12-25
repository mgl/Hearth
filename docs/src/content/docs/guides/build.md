---
title: Build from source
description: Build the desktop app, the relay and the browser client from source.
---

## Requirements

- **Rust 1.100**: install [rustup](https://rustup.rs). The toolchain is
  pinned in `rust-toolchain.toml` and installs itself on the first `cargo`
  command.
- **cmake** and **clang** on every system, and [**nasm**](https://www.nasm.us)
  on x86-64: without its assembly, AV1 is too slow for a call.
- **Linux**: the Wayland, xkbcommon, ALSA/PipeWire, fontconfig and Vulkan
  development packages. On Ubuntu:

  ```bash
  sudo apt install build-essential cmake nasm pkg-config clang llvm lld libclang-dev \
    libwayland-dev libxkbcommon-dev libvulkan-dev libfontconfig-dev libfreetype-dev \
    libasound2-dev libpipewire-0.3-dev
  ```

- **Windows**: Visual Studio Build Tools with the C++ workload.
- **macOS**: Xcode command line tools.

The first build downloads the DeepFilterNet3 model (36 MB, pinned by hash)
from raw.githubusercontent.com. Offline, point `HEARTH_DFN_MODEL` at a local
copy.

## Desktop app and relay

```bash
git clone https://github.com/mgl/hearth.git
cd hearth
cargo build --release
```

Then start a relay and connect the app to it:

```bash
./target/release/hearth-server --listen 0.0.0.0:7443 --data ./relay-data
./target/release/hearth relay.example.org:7443
```

## Browser client

The browser build needs the `wasm32-unknown-unknown` target, a
`wasm-bindgen-cli` that matches the `wasm-bindgen` version in `Cargo.lock`,
and `clang` and `llvm-ar` on the `PATH`:

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
scripts/build-web.sh          # release build
scripts/build-web.sh --dev    # faster build, larger and slower module
```

The output goes to `web/`. See [Browser client](../../reference/web/) to
host it.

## Android app

The app is a prototype: it becomes a device of an identity that is already on
a computer, and reads and writes messages while it is open. It has no
notifications and no calls yet.

It needs a JDK 21 and the [Android command line
tools](https://developer.android.com/studio#command-line-tools-only), with
`ANDROID_HOME` set to their folder:

```bash
sdkmanager "ndk;29.0.14206865"    # Gradle installs the rest
cd android
./gradlew testDebugUnitTest       # on a virtual phone, with a real relay
./gradlew assembleRelease         # app/build/outputs/apk/release/
```

The APK is for 64-bit Arm phones; `-Phearth.abis=x86_64` makes one for an
emulator. It is signed with the debug key of your machine, so an APK built on
another machine does not install over it.

To try it without a second computer, `cargo run -p hearth-mobile --example
desk` starts a relay and a computer with a contact who answers, and prints the
link of the code to scan.

## Check your change

Before you open a pull request:

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --locked --target wasm32-unknown-unknown -p hearth-app -p hearth-client-web -p hearth-voice --lib -- -D warnings
cargo test --workspace -- --skip voice_over_weak_networks
```

[Testing](../../reference/testing/) describes every suite, and
[CONTRIBUTING.md](https://github.com/mgl/hearth/blob/main/CONTRIBUTING.md)
the rest of the process.

## This documentation

The site lives in `docs/` and is built with
[Starlight](https://starlight.astro.build). It needs Node.js 26 and pnpm:

```bash
cd docs
pnpm install
pnpm dev      # http://localhost:4321/hearth/
pnpm build    # static site in docs/dist/
```

Pages are Markdown files in `docs/src/content/docs/`. Every push to `main`
that touches `docs/` publishes the site to GitHub Pages.
