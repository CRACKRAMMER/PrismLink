# PrismLink Platform Setup & Permissions Guide

## 1. Linux Host (Wayland-First, Native Packages — No Flatpak)

### KDE Plasma 6 (P1 Prompt-Free Native + Virtual Displays)
Install the system `.desktop` file declaring KDE restricted interfaces so KWin grants prompt-free `zkde_screencast_unstable_v1` (including `stream_virtual_output_with_description`) and `org.kde.KWin.EIS.RemoteDesktop`:
```bash
sudo ./packaging/linux/install-kde-host-desktop.sh /usr/bin/prismlink-host
```
Ensure `Exec=` matches your installed `prismlink-host` path (`/usr/bin/prismlink-host` when installed via `PKGBUILD`, `.deb`, or `.rpm`).

### GNOME Mutter (P2), wlroots (P3) & XDG Portal Fallback (P4)
- **GNOME Mutter (P2)**: Uses `org.gnome.Mutter.ScreenCast` (`RecordArea` to avoid `mutter#3903` Direct Scanout freeze), `org.gnome.Mutter.RemoteDesktop` EIS, and native D-Bus session clipboard (`org.gnome.Mutter.RemoteDesktop.Session`).
- **wlroots (P3 — Sway / Hyprland / River)**: Probes `ext_image_copy_capture_manager_v1` / `zwlr_screencopy_manager_v1`, `zwlr_virtual_pointer_manager_v1`, `zwp_virtual_keyboard_manager_v1`, and `ext_data_control_manager_v1`, with `wlopm` DPMS privacy support.
- **XDG Portal Fallback (P4)**: Supports multi-monitor capture (`multiple = true`), D-Bus `org.freedesktop.portal.Clipboard`, and automatically saves & atomically rotates `persist_mode = 2` `restore_token` under `$XDG_STATE_HOME/prismlink/portal_restore_token` (default `~/.local/state/prismlink/portal_restore_token`, `0600` permissions).

### Virtual Gamepads & UDP Buffer Tuning
```bash
sudo install -Dm644 packaging/linux/99-prismlink-uinput.rules /usr/lib/udev/rules.d/99-prismlink-uinput.rules
sudo install -Dm644 packaging/linux/99-prismlink.conf /usr/lib/sysctl.d/99-prismlink.conf
sudo udevadm control --reload-rules && sudo udevadm trigger
sudo sysctl -p /usr/lib/sysctl.d/99-prismlink.conf
sudo usermod -aG input "$USER"
```

### Virtual Microphone & Clipboard
- **Virtual Mic**: Zero third-party drivers — PrismLink natively registers a PipeWire `Audio/Source/Virtual` node (`PrismLink Virtual Microphone`).
- **Clipboard**: Uses Wayland `ext-data-control-v1` (KDE/wlroots) or D-Bus session clipboard (GNOME/Portal) with non-blocking offloaded transfer and SHA-256 anti-loop.

---

## 2. Windows Host
- **Capture & Hardware Encoding**: Zero-copy DXGI Desktop Duplication across multi-adapter/multi-output setups with D3D11 VideoProcessor BGRA→NV12 + Media Foundation low-latency HW MFT (NVENC / AMF / Intel QSV) and automatic fallback.
- **Gamepads**: Install **ViGEmBus** (`ViGEmClient.dll` loaded dynamically) for Xbox 360 / DualShock 4 virtual controllers with rumble feedback.
- **Virtual Microphone**: Install **VB-CABLE** (or Steam Streaming Microphone) to avoid kernel driver signing; PrismLink automatically detects and routes uplink voice to it via WASAPI Render.
- **Virtual Displays**: Install **SudoVDA** or **Virtual-Display-Driver (IDD)**; PrismLink discovers the adapter via `EnumDisplayDevicesW` and switches modes via `ChangeDisplaySettingsExW`.
- **Service Mode**: Run `prismlink-host --service` (registered by the MSI installer) for UAC & lock-screen desktop capture via `OpenInputDesktop`.

---

## 3. macOS Host
- **TCC Permissions**: Grant **Screen Recording** and **Accessibility** to `PrismLink.app` in *System Settings → Privacy & Security*.
- **Capture & Hardware Encoding**: Native `ScreenCaptureKit` (`IOSurface`/`CVPixelBuffer` + native system audio) → real-time `VideoToolbox` (`VTCompressionSession`, zero B-frame reordering, H.264/HEVC/AV1/HDR10).
- **Virtual Microphone (User-Space CoreAudio HAL)**: Run `packaging/macos/install-hal-plugin.sh` (or copy `PrismLinkVirtualMic.driver` into `/Library/Audio/Plug-Ins/HAL/` and run `sudo killall coreaudiod`).
- **Virtual Displays**: Uses native CoreGraphics `CGVirtualDisplay` (macOS 12.3+, zero kexts).

---

## 4. Self-Hosted Zero-Knowledge NAT Traversal & Relay (`prismlink-relay`)
For cross-network access without Tailscale, deploy the lightweight `prismlink-relay` binary (TCP + UDP `:48995`) using `packaging/relay/Dockerfile` or `packaging/relay/prismlink-relay.service`:
```bash
prismlink-relay --bind 0.0.0.0:48995 --relay-key "<strong-shared-secret>"
```
- **Strictly Zero-Knowledge**: All sessions negotiate TLS 1.3 mutual Ed25519 authentication + RFC 5705 EKM + AES-128-GCM end-to-end. The relay only coordinates STUN reflection / UDP hole-punching and forwards opaque ciphertext frames when P2P punching fails.
- Configure `relay_server` and `relay_key` on Host (`/admin` → Network) and Client (Settings → Network or Android Dashboard).

---

## 5. Built-In Lite Web Client & Tailscale HTTPS
Browser Pointer Lock, Async Clipboard API (`image/png` + text), and `getUserMedia` microphone require a **secure context** (`https://` or `localhost`). On Tailscale, provision a trusted cert in one command:
```bash
tailscale cert my-host.tailnet-xxxx.ts.net
prismlink-host --enable-web --issue-pin \
  --tls-cert my-host.tailnet-xxxx.ts.net.crt \
  --tls-key  my-host.tailnet-xxxx.ts.net.key
```

---

## 6. Driverless Local ASR Voice Typing (`PRISMLINK_ASR_CMD`)
Configure any local speech-to-text CLI (e.g., `whisper.cpp`) on the desktop client without shell invocation:
```bash
export PRISMLINK_ASR_CMD="whisper-cli -m /path/to/ggml-base.bin -f {wav} --no-timestamps"
./target/release/prismlink-client
```
Press `Ctrl+Alt+Shift+V` in-stream to open the floating Voice Typing panel. Temporary WAV recordings are written with `0600` permissions and immediately deleted upon completion or error.

---

## 7. Host System Tray, Local `/admin` Console & Desktop Launcher
- `prismlink-host` stores its Ed25519 identity and paired clients under `$XDG_DATA_HOME/prismlink/host` (Windows `%LOCALAPPDATA%\PrismLink\host`, macOS `~/Library/Application Support/PrismLink/host`), independent of current working directory.
- Loopback-only management console binds at `http://127.0.0.1:48992/admin` with 30-second single-use bootstrap tokens, `HttpOnly; SameSite=Strict` cookies, DNS rebinding protection, and live per-session permissions / approval / chat controls.
- **Linux Wayland / Hybrid-GPU / NVIDIA WebKitGTK Blank Window Fix**: Set `PRISMLINK_WEBKIT_COMPAT=1 prismlink-launcher` if WebKitGTK fails to composite under hybrid GPUs (the native `prismlink-client` streaming window always runs pure Vulkan/wgpu with full hardware DMA-BUF zero-copy).
