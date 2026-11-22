# PrismLink Android Client (`apps/android`)

Native Android low-latency streaming client powered by `prismlink-client-core` (Rust + UniFFI) and Jetpack Compose.

## Architecture
- **Core**: `prismlink-client-core` cross-compiled via `cargo-ndk` + `UniFFI` (`crates/client-core/src/ffi.rs`) with 16 KB ELF page alignment
- **UI**: Kotlin + Jetpack Compose (`MainActivity.kt`, shared Prism dark/light design tokens)
- **Video**: `MediaCodec` (`KEY_LOW_LATENCY`) hardware decode rendering zero-copy to `SurfaceView`
- **Audio**: `Oboe` / `AAudio` lock-free ring buffer + WebRTC AEC3
- **Input**: `requestPointerCapture`, touch/trackpad modes, and customizable translucent virtual gamepad

## Build
```bash
# 1. Build Rust native JNI libraries (.so) and regenerate UniFFI Kotlin bindings
./scripts/build-android.sh

# 2. Build Android APK with Gradle
cd apps/android && ./gradlew assembleDebug
```
