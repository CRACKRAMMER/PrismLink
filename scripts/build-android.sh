#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ABIS_CSV="arm64-v8a,x86_64"

while [ $# -gt 0 ]; do
  case "$1" in
    --abis)
      ABIS_CSV="$2"
      shift 2
      ;;
    -h|--help)
      echo "Usage: $(basename "$0") [--abis arm64-v8a,x86_64]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

IFS=',' read -r -a REQUESTED_ABIS <<< "$ABIS_CSV"
if [ ${#REQUESTED_ABIS[@]} -eq 0 ]; then
  echo "ERROR: No ABIs specified" >&2
  exit 2
fi
for abi in "${REQUESTED_ABIS[@]}"; do
  case "$abi" in
    arm64-v8a|x86_64) ;;
    *)
      echo "ERROR: Unsupported ABI '$abi' (expected arm64-v8a or x86_64)" >&2
      exit 2
      ;;
  esac
done

SDK_DIR="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}"
NDK_DIR="${ANDROID_NDK_HOME:-${NDK_HOME:-$(ls -d "$SDK_DIR"/ndk/* 2>/dev/null | sort -V | tail -n 1)}}"
NDK_BIN="$NDK_DIR/toolchains/llvm/prebuilt/linux-x86_64/bin"
TOOLCHAIN_CMAKE="$NDK_DIR/build/cmake/android.toolchain.cmake"

if [ ! -d "$NDK_BIN" ]; then
  echo "ERROR: Android NDK toolchain not found at $NDK_BIN" >&2
  exit 1
fi

CMAKE_BIN="$(command -v cmake || ls "$SDK_DIR"/cmake/*/bin/cmake 2>/dev/null | sort -V | tail -n 1)"
if [ -z "$CMAKE_BIN" ]; then
  echo "ERROR: cmake not found (install cmake or Android SDK CMake)" >&2
  exit 1
fi

OPUS_VER="1.5.2"
OPUS_SHA256="65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1"
OPUS_ROOT="$ROOT_DIR/target/android-opus"
OPUS_TARBALL="$OPUS_ROOT/opus-${OPUS_VER}.tar.gz"
OPUS_SRC="$OPUS_ROOT/opus-${OPUS_VER}"

build_android_libopus() {
  local abi="$1"
  local install_dir="$OPUS_ROOT/install-${abi}"
  local build_dir="$OPUS_ROOT/build-${abi}"

  if [ -f "$install_dir/lib/libopus.a" ] && [ -f "$install_dir/include/opus/opus_multistream.h" ]; then
    echo "  Using cached static libopus.a for $abi"
    return 0
  fi

  mkdir -p "$OPUS_ROOT"
  if [ ! -f "$OPUS_SRC/CMakeLists.txt" ]; then
    rm -rf "$OPUS_SRC"
    if [ ! -f "$OPUS_TARBALL" ]; then
      echo "  Downloading libopus ${OPUS_VER}..."
      curl -fSL "https://downloads.xiph.org/releases/opus/opus-${OPUS_VER}.tar.gz" -o "$OPUS_TARBALL.tmp"
      echo "${OPUS_SHA256}  $OPUS_TARBALL.tmp" | sha256sum -c -
      mv "$OPUS_TARBALL.tmp" "$OPUS_TARBALL"
    fi
    tar -xzf "$OPUS_TARBALL" -C "$OPUS_ROOT"
  fi

  echo "  Cross-compiling static libopus.a for Android $abi (API 29)..."
  rm -rf "$build_dir" "$install_dir"
  "$CMAKE_BIN" -S "$OPUS_SRC" -B "$build_dir" \
    -DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_CMAKE" \
    -DANDROID_ABI="$abi" \
    -DANDROID_PLATFORM=android-29 \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DBUILD_SHARED_LIBS=OFF \
    -DOPUS_BUILD_PROGRAMS=OFF \
    -DOPUS_BUILD_TESTING=OFF \
    -DOPUS_BUILD_SHARED_LIBRARY=OFF \
    -DCMAKE_INSTALL_PREFIX="$install_dir"
  "$CMAKE_BIN" --build "$build_dir" -j"$(nproc)"
  "$CMAKE_BIN" --install "$build_dir"
}

echo "[1/5] Cross-compiling real static libopus.a (${ABIS_CSV})..."
for abi in "${REQUESTED_ABIS[@]}"; do
  build_android_libopus "$abi"
done

echo "[2/5] Building Rust UniFFI shared libraries (${ABIS_CSV}, 16 KB ELF page-aligned + static libopus)..."
cd "$ROOT_DIR"

for abi in "${REQUESTED_ABIS[@]}"; do
  mkdir -p "apps/android/app/src/main/jniLibs/$abi"
  if [ "$abi" = "arm64-v8a" ]; then
    OPUS_DIR="$OPUS_ROOT/install-arm64-v8a" \
    CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android29-clang" \
    AR_aarch64_linux_android="$NDK_BIN/llvm-ar" \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android29-clang" \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
    cargo build -p prismlink-client-ffi --lib --release --target aarch64-linux-android
    cp target/aarch64-linux-android/release/libprismlink_client_ffi.so apps/android/app/src/main/jniLibs/arm64-v8a/
  elif [ "$abi" = "x86_64" ]; then
    OPUS_DIR="$OPUS_ROOT/install-x86_64" \
    CC_x86_64_linux_android="$NDK_BIN/x86_64-linux-android29-clang" \
    AR_x86_64_linux_android="$NDK_BIN/llvm-ar" \
    CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$NDK_BIN/x86_64-linux-android29-clang" \
    CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
    cargo build -p prismlink-client-ffi --lib --release --target x86_64-linux-android
    cp target/x86_64-linux-android/release/libprismlink_client_ffi.so apps/android/app/src/main/jniLibs/x86_64/
  fi
done

echo "[3/5] Building lock-free SPSC AAudio JNI bridge (16 KB ELF page-aligned, static libc++)..."
for abi in "${REQUESTED_ABIS[@]}"; do
  if [ "$abi" = "arm64-v8a" ]; then
    "$NDK_BIN/aarch64-linux-android29-clang++" -std=c++20 -O3 -Wall -Wextra -Werror -fno-exceptions -fno-rtti \
      -static-libstdc++ -shared -fPIC apps/android/app/src/main/cpp/oboe_aaudio_bridge.cpp -laaudio -llog \
      -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384 \
      -o apps/android/app/src/main/jniLibs/arm64-v8a/libprismlink_aaudio.so
  elif [ "$abi" = "x86_64" ]; then
    "$NDK_BIN/x86_64-linux-android29-clang++" -std=c++20 -O3 -Wall -Wextra -Werror -fno-exceptions -fno-rtti \
      -static-libstdc++ -shared -fPIC apps/android/app/src/main/cpp/oboe_aaudio_bridge.cpp -laaudio -llog \
      -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384 \
      -o apps/android/app/src/main/jniLibs/x86_64/libprismlink_aaudio.so
  fi
done

echo "[4/5] Verifying 16 KB (0x4000) ELF LOAD alignment, zero libc++_shared.so deps & real libopus symbols..."
for abi in "${REQUESTED_ABIS[@]}"; do
  for so in \
    "apps/android/app/src/main/jniLibs/$abi/libprismlink_client_ffi.so" \
    "apps/android/app/src/main/jniLibs/$abi/libprismlink_aaudio.so"; do
    phdrs="$("$NDK_BIN/llvm-readelf" -l "$so")"
    grep "LOAD" <<< "$phdrs" | grep -q "0x4000" || {
      echo "ERROR: $so is NOT 16 KB page aligned!" >&2
      exit 1
    }
    dyn="$("$NDK_BIN/llvm-readelf" -d "$so")"
    if grep -q "libc++_shared.so" <<< "$dyn"; then
      echo "ERROR: $so dynamically links libc++_shared.so (must use -static-libstdc++)!" >&2
      exit 1
    fi
    echo "  OK 16KB aligned + standalone: $so"
  done

  ffi_so="apps/android/app/src/main/jniLibs/$abi/libprismlink_client_ffi.so"
  syms="$("$NDK_BIN/llvm-nm" "$ffi_so" 2>/dev/null || true)"
  grep -q "opus_multistream_decode_float" <<< "$syms" || {
    echo "ERROR: $ffi_so missing real libopus decoder symbols!" >&2
    exit 1
  }
  grep -q "opus_multistream_encode_float" <<< "$syms" || {
    echo "ERROR: $ffi_so missing real libopus encoder symbols!" >&2
    exit 1
  }
  echo "  OK real static libopus 1.5.2 linked: $ffi_so"
done

BINDGEN_ABI="${REQUESTED_ABIS[0]}"
for abi in "${REQUESTED_ABIS[@]}"; do
  if [ "$abi" = "arm64-v8a" ]; then
    BINDGEN_ABI="arm64-v8a"
    break
  fi
done

echo "[5/5] Generating UniFFI Kotlin bindings (from $BINDGEN_ABI)..."
cargo run -p prismlink-client-ffi --features bindgen-cli --bin uniffi-bindgen -- \
  generate --library "apps/android/app/src/main/jniLibs/$BINDGEN_ABI/libprismlink_client_ffi.so" \
  --language kotlin --out-dir apps/android/app/src/main/java
# Normalize trailing whitespace in generated UniFFI bindings so `git diff --check` stays spotless.
python3 -c '
from pathlib import Path
p = Path("apps/android/app/src/main/java/uniffi/prismlink_client_ffi/prismlink_client_ffi.kt")
lines = p.read_text(encoding="utf-8").splitlines()
p.write_text("\n".join(line.rstrip(" \t") for line in lines) + "\n", encoding="utf-8")
'

echo "Android native libraries (16 KB aligned + real static libopus) and UniFFI Kotlin bindings ready in apps/android/."
