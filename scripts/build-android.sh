#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SDK_DIR="${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}"
NDK_DIR="${ANDROID_NDK_HOME:-$(ls -d "$SDK_DIR"/ndk/* 2>/dev/null | sort -V | tail -n 1)}"
NDK_BIN="$NDK_DIR/toolchains/llvm/prebuilt/linux-x86_64/bin"

if [ ! -d "$NDK_BIN" ]; then
  echo "ERROR: Android NDK toolchain not found at $NDK_BIN" >&2
  exit 1
fi

echo "[1/4] Building Rust UniFFI shared libraries (arm64-v8a + x86_64, 16 KB ELF page-aligned)..."
cd "$ROOT_DIR"

CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android29-clang" \
AR_aarch64_linux_android="$NDK_BIN/llvm-ar" \
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android29-clang" \
CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
cargo build -p prismlink-client-ffi --lib --release --target aarch64-linux-android

CC_x86_64_linux_android="$NDK_BIN/x86_64-linux-android29-clang" \
AR_x86_64_linux_android="$NDK_BIN/llvm-ar" \
CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$NDK_BIN/x86_64-linux-android29-clang" \
CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
cargo build -p prismlink-client-ffi --lib --release --target x86_64-linux-android

mkdir -p apps/android/app/src/main/jniLibs/arm64-v8a apps/android/app/src/main/jniLibs/x86_64
cp target/aarch64-linux-android/release/libprismlink_client_ffi.so apps/android/app/src/main/jniLibs/arm64-v8a/
cp target/x86_64-linux-android/release/libprismlink_client_ffi.so apps/android/app/src/main/jniLibs/x86_64/

echo "[2/4] Building lock-free SPSC AAudio JNI bridge (16 KB ELF page-aligned)..."
"$NDK_BIN/aarch64-linux-android29-clang++" -std=c++20 -O3 -Wall -Wextra -Werror -fno-exceptions -fno-rtti \
  -shared -fPIC apps/android/app/src/main/cpp/oboe_aaudio_bridge.cpp -laaudio -llog \
  -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384 \
  -o apps/android/app/src/main/jniLibs/arm64-v8a/libprismlink_aaudio.so

"$NDK_BIN/x86_64-linux-android29-clang++" -std=c++20 -O3 -Wall -Wextra -Werror -fno-exceptions -fno-rtti \
  -shared -fPIC apps/android/app/src/main/cpp/oboe_aaudio_bridge.cpp -laaudio -llog \
  -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384 \
  -o apps/android/app/src/main/jniLibs/x86_64/libprismlink_aaudio.so

echo "[3/4] Verifying 16 KB (0x4000) ELF LOAD segment alignment..."
for so in \
  apps/android/app/src/main/jniLibs/arm64-v8a/libprismlink_client_ffi.so \
  apps/android/app/src/main/jniLibs/x86_64/libprismlink_client_ffi.so \
  apps/android/app/src/main/jniLibs/arm64-v8a/libprismlink_aaudio.so \
  apps/android/app/src/main/jniLibs/x86_64/libprismlink_aaudio.so; do
  "$NDK_BIN/llvm-readelf" -l "$so" | grep LOAD | grep -q "0x4000" || {
    echo "ERROR: $so is NOT 16 KB page aligned!" >&2
    exit 1
  }
  echo "  OK 16KB aligned: $so"
done

echo "[4/4] Generating UniFFI Kotlin bindings..."
cargo run -p prismlink-client-ffi --features bindgen-cli --bin uniffi-bindgen -- \
  generate --library apps/android/app/src/main/jniLibs/arm64-v8a/libprismlink_client_ffi.so \
  --language kotlin --out-dir apps/android/app/src/main/java

echo "Android native libraries and UniFFI Kotlin bindings ready in apps/android/."
