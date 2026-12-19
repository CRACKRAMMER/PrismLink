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

## Offline emulator UI regression

Use a disposable, unlocked x86_64 emulator with a portrait phone profile and network disabled. The tests use the selected emulator only. Leave both test packages uninstalled before starting. The examples use Android 16, SDK Platform 36, Build Tools 36.1.0, JDK 21 and a separate Playwright 1.62 installation with Chromium and Firefox.

From the repository root, select the emulator and the SDK. Replace the example paths and serial with your local values.

```sh
export ANDROID_SERIAL=emulator-5566
export ANDROID_HOME="$HOME/Android/Sdk"
export PLAYWRIGHT_PATH=/path/to/node_modules/playwright
```

Rebuild both JNI libraries and Kotlin bindings together. Old x86_64 libraries may be missing methods even if Gradle successfully packages them. The Compose smoke test opens the pairing sheet, sends Android Back, visits Settings and returns to Devices. It removes the debug APK on exit.

```sh
bash scripts/build-android.sh --abis x86_64
(cd apps/android && ./gradlew -PprismlinkAbis=x86_64 :app:assembleDebug)
python3 apps/android/tests/smoke.py
```

The shared React controls run separately in a temporary Android WebView test APK. The APK has no network permission. Playwright supplies the production Web and desktop launcher assets, a synthetic status response and sample profiles. The test switches between password and PIN, measures the profile menu in both text directions, filters results and checks Escape during rename. The desktop run also covers narrow windows. Neither test starts a remote session.

```sh
pnpm --filter @prismlink/web build
pnpm --filter @prismlink/desktop-launcher build
node packages/ui/tests/menu-browser.mjs
bash packages/ui/tests/android-webview.sh
```
