#!/bin/bash
# Builds crates/coversync-ffi for Android and writes its Kotlin side. Gradle
# runs it (app/build.gradle.kts).
#
#   build-rust.sh <jniLibs> <kotlin> <abi>…      abi: arm64-v8a or x86_64
#
# It fills the folders <jniLibs>, with a library for each ABI, and <kotlin>. It
# needs the NDK, r28 or later for 16 KB pages, in $ANDROID_NDK_HOME or the
# newest in the SDK, and Rust's targets:
# rustup target add aarch64-linux-android x86_64-linux-android
set -euo pipefail

libs=$(realpath -m "$1")
kotlin=$(realpath -m "$2")
shift 2
api=30 # minSdk
cd "$(dirname "$0")/../.."

ndk=${ANDROID_NDK_HOME:-$(find "${ANDROID_HOME:?}/ndk" -mindepth 1 -maxdepth 1 | sort -V | tail -1)}
bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
target_dir=${CARGO_TARGET_DIR:-target}

# One build for all of them, so that they share the cores.
targets=()
for abi in "$@"; do
  case $abi in
    arm64-v8a) arch=aarch64 ;;
    x86_64) arch=x86_64 ;;
    *) echo "unknown ABI: $abi" >&2; exit 2 ;;
  esac
  target=$arch-linux-android
  clang=$bin/$target$api-clang
  export "CC_${target//-/_}=$clang" "AR_${target//-/_}=$bin/llvm-ar" \
    "CARGO_TARGET_$(tr a-z- A-Z_ <<< "$target")_LINKER=$clang"
  targets+=("$target")
done
cargo build --locked --release -p coversync-ffi --lib "${targets[@]/#/--target=}"

rm -rf "$libs" "$kotlin"
for target in "${targets[@]}"; do
  abi=$1
  shift
  built=$target_dir/$target/release/libcoversync_ffi.so
  mkdir -p "$libs/$abi"
  "$bin/llvm-strip" --strip-unneeded -o "$libs/$abi/libcoversync_ffi.so" "$built"
done
# The bindings are the same whichever library they're read from.
cargo run --locked --quiet -p coversync-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "$built" --language kotlin --no-format --out-dir "$kotlin"
