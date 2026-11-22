# PrismLink (`prismlink`) v0.1.0

**Cross-platform, competitive low-latency remote desktop & game streaming system** written in Rust.

PrismLink combines competitive ultra-low-latency streaming with modern remote office workflows across Linux (Wayland-first), Windows, macOS, Android, and Web:

- **Zero-Copy GPU Pipelines**: Linux PipeWire `DMA-BUF` → VA-API / Vulkan Video / NVENC (with low-latency `libx264`/`libx265` software encoding fallback for headless/no-GPU hosts), Windows DXGI Desktop Duplication / WGC, macOS ScreenCaptureKit + VideoToolbox.
- **Always-On End-to-End Encryption**: Ed25519 identity (`HostID`), TLS 1.3 mutual authentication + RFC 5705 EKM key derivation → AES-128-GCM encrypted UDP with 20B AAD, RFC 6479 64-bit replay window, and 64-bit `SessionID` path migration.
- **3-Tier Link Profile Engine**: Happy Eyeballs automatic LAN Direct (`<= 1420B`, up to 150 Mbps / 1440p120 / 4K60) → Tailscale P2P (`<= 1180B` WireGuard MTU 1280 safe) → Tailscale DERP (`<= 1150B` emergency mode).
- **Competitive FPS, HDR10 & Sharp Text**: H.264 / HEVC / AV1, 10-bit BT.2020 HDR10 PQ, honest `HW 4:4:4` vs `SW 4:4:4 (Sharp Text)` with static-frame downclocking, decoupled Video Decoder (`Auto` / `VA-API` / `Vulkan Video` / `Software`) & Render Backend (`Auto` / `Vulkan` / `Compatibility (GL)`), multi-channel Opus (2.0 / 5.1 / 7.1), multi-gamepad + rumble + 6-axis IMU.
- **Profiles, Office & Dual-Mode Voice**: Built-in & user-saved custom streaming profiles with instant switching, anti-loop SHA-256 lazy-fetch bidirectional clipboard (`ext-data-control-v1` / Win32 Delayed Rendering / `NSPasteboard`), full-duplex virtual microphone (PipeWire `Audio/Source/Virtual` / VB-CABLE / CoreAudio `AudioServerPlugIn`) with client-side WebRTC AEC3, and driverless local ASR UTF-8 voice typing (`PRISMLINK_ASR_CMD`).
- **Full Platform Reach**: Tauri v2 Desktop Launcher + pure native Desktop Client (SDL3 + wgpu/Vulkan + egui), Built-in Sans-I/O `str0m` WebRTC Gateway + embedded TypeScript/Vite Lite Web Client, Native Android Client (UniFFI + Jetpack Compose + `MediaCodec` `KEY_LOW_LATENCY` + Oboe/AAudio), and Dynamic Virtual Displays (KDE KWin / Windows IDD / macOS `CGVirtualDisplay`).

## Quick Start

### 1. Build (Linux / Windows / macOS)
```bash
# Build shared UI package, embedded Lite Web + Host /admin console, and Desktop Launcher frontend
pnpm install --frozen-lockfile
pnpm --filter @prismlink/web build
pnpm --filter @prismlink/desktop-launcher build

# Build Release Host & Native Streaming Client (embeds apps/web/dist into prismlink-host)
cargo build --release --bin prismlink-host --bin prismlink-client

# Build Tauri v2 Desktop Launcher binary (optional; prismlink-client also runs standalone)
cargo build --release --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml
```

### 2. Run Host (Zero-CLI System Tray + Local `/admin` Console)
```bash
# Starts native tray (KDE/GNOME SNI, Win/macOS tray-icon) + local-only http://127.0.0.1:48992/admin
./target/release/prismlink-host --issue-pin --enable-web --web-port 48991
```
Right-click the tray icon to open the **Host Admin Console** (`http://127.0.0.1:48992/admin`), display the 6-digit PIN & `prismlink://pair` QR code, run environment diagnostics, toggle WebRTC / Virtual Display, or disconnect active sessions.

### 3. Run Desktop Launcher or Native Client
```bash
# Launch Desktop Launcher (Tauri v2 Dashboard, Profile Switcher, Pairing & "This Device" Host Management)
./apps/desktop-launcher/src-tauri/target/release/prismlink-launcher

# Or run the pure native SDL3 + Vulkan/wgpu streaming client directly (no Tauri/WebKitGTK needed)
./target/release/prismlink-client --connect <HOST_IP>:48989 --pin <6_DIGIT_PIN> --codec av1
```

### 4. Lite Web Client
Open `http://<HOST_IP>:48991` (or `https://<host>.ts.net:48991` using `tailscale cert` for Pointer Lock, Clipboard API, and Microphone).

### 5. Android Native Libraries & UniFFI Kotlin Bindings
```bash
./scripts/build-android.sh
```

## Architecture & Documentation
- [Protocol RFC v1](docs/protocol-rfc.md) — Wire format, TLS 1.3 EKM, AES-128-GCM, FEC-then-Encrypt, Link Profiles, and Channels
- [Architecture Decision Record (ADR-0001)](docs/adr/0001-phase0-architecture.md) — Core 4-layer decoupling, zero-copy pipelines, and cross-platform compilation boundaries
- [Platform Setup & Permissions Guide](docs/platform-setup.md) — KDE `.desktop`, GNOME/Portal, `/dev/uinput`, Windows ViGEm/VB-CABLE/IDD, macOS TCC/CoreAudio, Tailscale HTTPS, Local ASR, Host `/admin` Security & Linux Wayland Launcher Notes
- [Linux KDE Plasma 6 Setup Guide](docs/linux-kde-setup.md) — Prompt-free KWin ScreenCast + EIS permission setup and UDP buffer sysctl tuning
- [Prism UI Design Specification](packages/ui/PRISM_DESIGN_SPEC.md) — Shared design system tokens, light/dark themes, and component architecture
- [Lite Web Client README](apps/web/README.md) & [Android Client README](apps/android/README.md)
