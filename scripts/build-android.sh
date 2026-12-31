#!/usr/bin/env bash
# The Rust part of the Android app, which Gradle calls (android/app/build.gradle.kts).
#   scripts/build-android.sh bindings <folder>           Kotlin bindings, and what the tests use
#   scripts/build-android.sh libraries <folder> <abi>... the core, for each kind of phone
set -euo pipefail
cd "$(dirname "$0")/.."
what=$1 out=$2
shift 2

if [[ $what == bindings ]]; then
  cargo build --locked -p hearth-mobile --bins --example desk --features bindgen
  cargo rustc --locked -p hearth-mobile --lib --crate-type cdylib --features bindgen
  lib=target/debug/libhearth_mobile.so
  [[ $(uname) == Darwin ]] && lib=${lib%.so}.dylib
  target/debug/uniffi-bindgen generate --library "$lib" --language kotlin --no-format --out-dir "$out"
  exit
fi

ndk=${ANDROID_NDK_HOME:-${ANDROID_HOME:?set it to the folder of the Android SDK}/ndk/${HEARTH_NDK:-}}
[[ -d $ndk/toolchains ]] || { echo "no Android NDK in $ndk" >&2; exit 1; }
bin=$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)
# minSdk in android/app/build.gradle.kts
api=29
# what the build of libopus asks for
export ANDROID_NDK_HOME=$ndk ANDROID_PLATFORM=android-$api
# those of an earlier build for other phones
rm -f "$out"/*/libhearth_mobile.so
for abi in "$@"; do
  case $abi in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) echo "unknown ABI: $abi" >&2; exit 1 ;;
  esac
  rustup target add "$target"
  var=${target//-/_}
  export "CC_$var=$bin/$target$api-clang" "CXX_$var=$bin/$target$api-clang++" "AR_$var=$bin/llvm-ar"
  export "CARGO_TARGET_$(tr '[:lower:]' '[:upper:]' <<<"$var")_LINKER=$bin/$target$api-clang"
  cargo rustc --locked --release -p hearth-mobile --lib --crate-type cdylib --target "$target"
  mkdir -p "$out/$abi"
  cp "target/$target/release/libhearth_mobile.so" "$out/$abi/"
done
