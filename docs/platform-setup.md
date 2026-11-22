# PrismLink Platform Setup & Permissions Guide

## 1. Linux Host (Wayland-First, Native Packages — No Flatpak)

### KDE Plasma 6 (P1 Prompt-Free Native + Virtual Displays)
Install the system `.desktop` file declaring KDE restricted interfaces so KWin grants prompt-free `zkde_screencast_unstable_v1` (including `stream_virtual_output_with_description`) and `org.kde.KWin.EIS.RemoteDesktop`:
```bash
sudo install -Dm644 packaging/linux/org.prismlink.Host.desktop \
  /usr/share/applications/org.prismlink.Host.desktop
```
Ensure `Exec=` matches your installed `prismlink-host` path (`/usr/bin/prismlink-host` when installed via `PKGBUILD` / `.deb`).

### GNOME Mutter (P2 Native) & XDG Portal Fallback (P4)
- **GNOME**: Uses `org.gnome.Mutter.ScreenCast` (`RecordArea` to avoid `mutter#3903` Direct Scanout freeze) + `org.gnome.Mutter.RemoteDesktop` EIS.
- **Portal Fallback**: Automatically saves and atomically rotates `persist_mode = 2` `restore_token` under `~/.config/prismlink/portal_restore_token` (0600 permissions).

### Virtual Gamepads (`inputtino` `/dev/uinput` + `/dev/uhid`)
```bash
sudo install -Dm644 packaging/linux/99-prismlink-uinput.rules /usr/lib/udev/rules.d/99-prismlink-uinput.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
sudo usermod -aG input "$USER"
```

### Virtual Microphone & Clipboard
- **Virtual Mic**: Zero third-party drivers — PrismLink natively registers a PipeWire `Audio/Source/Virtual` node (`PrismLink Virtual Microphone`).
- **Clipboard**: Uses Wayland `ext-data-control-v1` with non-blocking offloaded pipe transfer.

---

## 2. Windows Host
- **Capture**: Zero-copy DXGI Desktop Duplication (primary) + Windows.Graphics.Capture fallback.
- **Gamepads**: Install **ViGEmBus** for Xbox 360 / DualShock 4 virtual controllers with rumble.
- **Virtual Microphone**: Install **VB-CABLE** (or Steam Streaming Microphone) to avoid kernel driver signing; PrismLink automatically detects and routes uplink voice to it.
- **Virtual Displays**: Install **SudoVDA** or **Virtual-Display-Driver (IDD)**; PrismLink discovers the adapter via `EnumDisplayDevicesW` and switches modes via `ChangeDisplaySettingsExW`.

---

## 3. macOS Host
- **TCC Permissions**: Grant **Screen Recording** and **Accessibility** to `PrismLink.app` in *System Settings → Privacy & Security*.
- **Virtual Microphone (User-Space HAL)**: Copy `PrismLinkAudio.driver` built by `packaging/macos/build-dmg.sh` into `/Library/Audio/Plug-Ins/HAL/` and restart CoreAudio (`sudo killall coreaudiod`).
- **Virtual Displays**: Uses native CoreGraphics `CGVirtualDisplay` (macOS 12.3+, zero kexts).

---

## 4. Built-In Lite Web Client & Tailscale HTTPS
Browser Pointer Lock, Async Clipboard API, and `getUserMedia` microphone require a **secure context** (`https://` or `localhost`). On Tailscale, provision a trusted cert in one command:
```bash
tailscale cert my-host.tailnet-xxxx.ts.net
prismlink-host --enable-web --issue-pin \
  --tls-cert my-host.tailnet-xxxx.ts.net.crt \
  --tls-key  my-host.tailnet-xxxx.ts.net.key
```

---

## 5. Driverless Local ASR Voice Typing (`PRISMLINK_ASR_CMD`)
Configure any local speech-to-text CLI (e.g., `whisper.cpp`) on the desktop client without shell invocation:
```bash
export PRISMLINK_ASR_CMD="whisper-cli -m /path/to/ggml-base.bin -f {wav} --no-timestamps"
./target/release/prismlink-client
```
Press `Ctrl+Alt+Shift+V` in-stream to open the floating Voice Typing panel. Temporary WAV recordings are written with `0600` permissions and immediately deleted upon completion or error.

---

## 6. Host System Tray, Local `/admin` Console & Desktop Launcher

### Host System Tray & Local-Only `/admin` (`127.0.0.1:48992`)
- `prismlink-host` starts a native system tray icon by default (KDE/GNOME StatusNotifierItem via `ksni`, Windows/macOS via `tray-icon`; disable with `--no-tray`) and binds a loopback-only management console at `http://127.0.0.1:48992/admin` (disable with `--no-admin`, change port with `--admin-port`).
- Clicking **Open Admin Console** or **Show Pairing Code & QR** from the tray mints a 30-second single-use bootstrap token (`GET /admin?token=...`), sets an `HttpOnly; SameSite=Strict; Path=/admin` session cookie, and immediately redirects (`302`) to strip the token from the URL.
- All `/admin/api/*` endpoints enforce `Host` validation (DNS rebinding guard), Cookie/Bearer auth, and `Origin` / `Sec-Fetch-Site` checks on write methods (`POST`/`PATCH`/`DELETE`). The external WebRTC port (`48991`) always returns `404` for `/admin*`.
- Local CLI/Desktop Launcher automation reads the `0600` session token from `~/.local/state/prismlink/admin_session.json` and persists Host preferences atomically to `~/.config/prismlink/host.toml`.

### Desktop Launcher (`prismlink-launcher`, Tauri v2) & Linux Wayland WebKitGTK Troubleshooting
- The Tauri v2 Desktop Launcher (`apps/desktop-launcher`) renders the Obsidian Dark / Alabaster Light Host Dashboard, Pairing Wizard, and **This Device** Host Management tab, and spawns the pure native `prismlink-client --session-ipc` binary (SDL3 + wgpu/Vulkan) for zero-copy streaming.
- Binary lookup order for `prismlink-client`: `PRISMLINK_CLIENT_BIN` → sibling binary in the same directory as `prismlink-launcher` → workspace `target/{release,debug}` → `PATH`.
- **Standalone CLI mode remains 100% independent**: `./target/release/prismlink-client --connect <HOST_IP>:48989` works without Tauri or WebKitGTK.
- **Linux Wayland / Hybrid-GPU / NVIDIA WebKitGTK Blank Window Fix**:
  - If the Tauri Launcher window appears blank or fails to composite under Wayland with proprietary NVIDIA or hybrid GPU drivers, set:
    ```bash
    PRISMLINK_WEBKIT_COMPAT=1 prismlink-launcher
    ```
  - PrismLink automatically detects NVIDIA DRM/Vulkan environments (`__NV_PRIME_RENDER_OFFLOAD`, `/proc/driver/nvidia/version`, `GBM_BACKEND=nvidia-drm`, or `PRISMLINK_WEBKIT_COMPAT=1`) and applies `WEBKIT_DISABLE_DMABUF_RENDERER=1` at process entry before GTK/WebKit initialization.
  - Note: this affects only the Launcher UI shell; the native `prismlink-client` streaming window always runs pure Vulkan/wgpu with full hardware DMA-BUF zero-copy.
