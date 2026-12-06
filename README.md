# PrismLink (`prismlink`)

**Cross-platform, competitive low-latency remote desktop and game streaming system** written in Rust.

PrismLink combines ultra-low-latency GPU-zero-copy streaming with modern remote office workflows across **Linux (Wayland-first)**, **Windows**, **macOS**, **Android**, and **Web** — unified into a single desktop application and CLI (`prismlink`) plus an optional zero-knowledge relay (`prismlink-relay`).

---

## Highlights

- **Unified All-in-One App (`prismlink`)**: One desktop binary serves as the Workbench GUI, Local Access & Host daemon (`prismlink host`), native streaming player (`prismlink stream`), and system tray controller.
- **Zero-Copy GPU Pipelines**:
  - **Linux**: PipeWire `DMA-BUF` → VA-API / Vulkan Video / NVENC (with low-latency `libx264`/`libx265` fallback), prompt-free KDE Plasma 6 / GNOME Mutter / wlroots / XDG Portal routing, and dynamic KDE KWin virtual displays.
  - **Windows**: DXGI Desktop Duplication (primary) + WGC fallback → NVENC / AMF / QSV, Win32 `SendInput`, ViGEmBus, WASAPI Loopback, and IDD virtual display support.
  - **macOS**: ScreenCaptureKit (`IOSurface` / `CVPixelBuffer`) → VideoToolbox, `CGEventPost`, CoreAudio `AudioServerPlugIn` virtual mic, and `CGVirtualDisplay` support.
- **Always-On End-to-End Encryption & Per-Device Trust**:
  - Ed25519 identity (`HostID`), TLS 1.3 mutual authentication + RFC 5705 EKM key derivation → AES-128-GCM encrypted UDP (20B AAD, RFC 6479 64-bit replay window, 64-bit `SessionID` path migration).
  - Strictly **per-device** authorization for lock-screen / SDDM auto-unlock and connection approval bypass (mutual Host + Client opt-in per paired device).
- **3-Tier Adaptive Link Profiles**: Happy Eyeballs automatic LAN Direct (`<= 1420B`, up to 150 Mbps / 1440p 120fps / 4K60) → Tailscale P2P (`<= 1180B` WireGuard MTU 1280 safe) → Tailscale DERP / self-hosted `prismlink-relay` (`<= 1150B`).
- **Modern Remote Office & Media**:
  - H.264 / HEVC / AV1, 10-bit BT.2020 HDR10, YUV 4:4:4 sharp text mode with static-frame downclocking, and multi-channel Opus (2.0 / 5.1 / 7.1).
  - Loop-proof SHA-256 lazy-fetch bidirectional clipboard, resumable file transfer + remote file browser, full-duplex virtual microphone with WebRTC AEC3 echo cancellation, and local ASR voice typing (`PRISMLINK_ASR_CMD`).
- **Native Mobile & Lite Web**:
  - **Android** (`com.crackrammer.prismlink`): Rust `UniFFI` + Jetpack Compose + `MediaCodec` `KEY_LOW_LATENCY` + lock-free AAudio + dual-mode PC keyboard (System IME HID + built-in QWERTY) + per-host settings & auto-unlock.
  - **Web Lite**: Built-in sans-I/O `str0m` WebRTC gateway with embedded TypeScript/Vite client.

---

## Installation

### Arch Linux (Pacman Repository)
Add the `[crackrammer]` repository to `/etc/pacman.conf`:
```ini
[crackrammer]
SigLevel = Optional TrustAll
Server = https://crackrammer.github.io/arch-repo/arch/$arch
```
Then install:
```bash
sudo pacman -Sy prismlink
# Optional standalone relay server:
sudo pacman -S prismlink-relay
```

### macOS (Homebrew Cask)
```bash
brew tap crackrammer/tap
brew install --cask prismlink
```

### Windows / Linux (DEB, RPM, AppImage) / Android APK
Download prebuilt installers and signed Android APKs from [GitHub Releases](https://github.com/CRACKRAMMER/PrismLink/releases).

---

## Building from Source

### Prerequisites
- Rust `1.88+`, Node.js `22+`, `pnpm 9+`, `protobuf-compiler`, `cmake`
- Platform native libs (Linux: PipeWire, Opus, FFmpeg, Vulkan, VA-API, Wayland, WebKitGTK 4.1, SDL3; macOS: Homebrew `opus ffmpeg protobuf sdl3`; Android: SDK 36 + NDK 29 + JDK 21)

### 1. Build Frontend & Unified Desktop Binary
```bash
pnpm install --frozen-lockfile
pnpm --filter @prismlink/web build
pnpm --filter @prismlink/desktop-launcher build

# Unified desktop binary (GUI Workbench + host daemon + native SDL3/Vulkan stream player)
cargo build --release --locked --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml --bin prismlink

# Optional standalone zero-knowledge relay binary
cargo build --release --locked --bin prismlink-relay
```

### 2. Run
```bash
# Launch the unified desktop app (Workbench, Local Access & Unified Settings Center)
./apps/desktop-launcher/src-tauri/target/release/prismlink

# Or run headless/background host daemon directly
./apps/desktop-launcher/src-tauri/target/release/prismlink host --issue-pin --enable-web --web-port 48991

# Or connect directly from CLI using the native SDL3 + Vulkan player
./apps/desktop-launcher/src-tauri/target/release/prismlink stream --connect <HOST_IP>:48989 --pin <6_DIGIT_PIN>
```

### 3. Build Android Native Libraries & APK
```bash
./scripts/build-android.sh
(cd apps/android && ./gradlew assembleDebug)
```

---

## Documentation
- [Protocol RFC v1](docs/protocol-rfc.md) — Wire format, TLS 1.3 EKM, AES-128-GCM, RS-FEC, Link Profiles, and Channels
- [Architecture Decision Record (ADR-0001)](docs/adr/0001-phase0-architecture.md) — Core 4-layer decoupling and zero-copy boundaries
- [Platform Setup & Permissions Guide](docs/platform-setup.md) — Linux Wayland, `/dev/uinput`, Windows ViGEm/VB-CABLE/IDD, macOS TCC/CoreAudio, Tailscale HTTPS, and Local ASR
- [Linux KDE Plasma 6 Setup](docs/linux-kde-setup.md) & [SDDM Unattended Lock-Screen Unlock](docs/linux-sddm-unlock.md)
- [CI, Release & Local Packaging Guide](docs/release-and-ci.md)
- [Prism UI Design Specification](packages/ui/PRISM_DESIGN_SPEC.md)

## License
Licensed under the **Mozilla Public License 2.0** ([LICENSE](LICENSE)).
