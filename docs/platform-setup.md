# PrismLink Platform Setup & Permissions Guide

## 1. Linux Host (Wayland-First, Native Packages — No Flatpak)

### KDE Plasma 6 (P1 Prompt-Free Native + Virtual Displays)
The native DEB, RPM and Arch packages install `/usr/share/applications/com.crackrammer.prismlink.desktop`. Check that its `Exec=/usr/bin/prismlink` matches the executable running the host. The entry declares the restricted screencast and EIS interfaces for KWin.

For a manual installation, run the helper from the repository root with the absolute path of the installed executable.

```bash
sudo ./packaging/linux/install-kde-host-desktop.sh /usr/bin/prismlink
```

### Optional desktop tray
The launcher works without a GTK 3 AppIndicator library. For a tray icon, install `libayatana-appindicator3-1` on Ubuntu, `libayatana-appindicator-gtk3` on Fedora or `libappindicator` on Arch, then restart the launcher. Your desktop also needs a tray that displays application indicators.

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
- **Virtual microphone**. Install **VB-CABLE** or **Steam Streaming Microphone** and enable its playback endpoint in Windows Sound settings. For VB-CABLE, leave CABLE Input enabled for playback and select CABLE Output as the microphone in your calling app. PrismLink checks the active driver interface even if you rename the endpoint. It never sends remote voices to the default speakers.
- If the device becomes unavailable, enable it again and keep the voice connection open. After a five-second pause following a detected failure, the next speech starts another attempt. Audio received during that pause is discarded.
- **Virtual Displays**: Install **SudoVDA** or **Virtual-Display-Driver (IDD)**; PrismLink discovers the adapter via `EnumDisplayDevicesW` and switches modes via `ChangeDisplaySettingsExW`.
- **Service Mode**: The MSI registers the on-demand `PrismLinkHost` service with `prismlink.exe host --enable-web --no-tray`. For interactive host options, run `prismlink.exe host --help` from the installation directory.

---

## 3. macOS Host
- **TCC Permissions**: Grant **Screen Recording** and **Accessibility** to `PrismLink.app` in *System Settings → Privacy & Security*.
- **Capture & Hardware Encoding**: Native `ScreenCaptureKit` (`IOSurface`/`CVPixelBuffer` + native system audio) → real-time `VideoToolbox` (`VTCompressionSession`, zero B-frame reordering, H.264/HEVC/AV1/HDR10).
- **Virtual Microphone (User-Space CoreAudio HAL)** — From the account that runs PrismLink, open Terminal in the mounted DMG and run `./install-hal-plugin.sh`. The installer requests administrator privileges, prepares the shared directory for that account and restarts CoreAudio. Audio will briefly stop. Select **PrismLink Virtual Microphone** in the recording app. You can open that app before the remote speaker starts talking. The plug-in checks for the shared audio buffer every 250 ms while waiting. If PrismLink reports that the shared directory is unavailable, rerun the installer from the same macOS account as the host.
- **Building the DMG** — Install the Xcode command line tools, Rust, Node.js, pnpm and `brew install cmake ninja meson pkg-config protobuf nasm`. Run `./packaging/macos/build-dmg.sh` on the target architecture. The script builds pinned shared libraries from verified archives in `target/macos/downloads`. The DMG includes their notices, sources and build script under `ThirdParty`.
- **Virtual Displays**: Uses native CoreGraphics `CGVirtualDisplay` (macOS 12.3+, zero kexts).

---

## 4. Self-Hosted Zero-Knowledge NAT Traversal & Relay (`prismlink-relay`)
Use the archive matching the server architecture. From its extracted directory, run `./prismlink-relay --help` or build a container with `docker build -t prismlink-relay .`. The archive Dockerfile copies the bundled executable. See the [deployment guide](../packaging/relay/README.md) for both TCP and UDP port mappings and the systemd service.

To build the image from a source checkout, run the following at the repository root.

```bash
docker build -f packaging/relay/Dockerfile -t prismlink-relay .
docker run --rm prismlink-relay --help
```

- **Strictly Zero-Knowledge**: All sessions negotiate TLS 1.3 mutual Ed25519 authentication + RFC 5705 EKM + AES-128-GCM end-to-end. The relay only coordinates STUN reflection / UDP hole-punching and forwards opaque ciphertext frames when P2P punching fails.
- Configure `relay_server` and `relay_key` on Host (`/admin` → Network) and Client (Settings → Network or Android Dashboard).

### Bitrate limits after a network change

The host’s bitrate setting is a ceiling across connections. The client uses the lower of that ceiling and the active path’s maximum. For example, a 200 Mbps host setting still allows up to 150 Mbps over direct LAN. A 10 Mbps setting also caps the LAN preset at 10 Mbps. The host sends its bitrate and error correction settings at connection time and when the path profile changes.

### Recovery when video or input stops

While the TCP session is connected, the desktop client checks the local source address selected by the operating system for the active direct peer every 500 milliseconds. If that address changes, the client tries a fresh UDP port for the same peer. A route change for an unrelated destination leaves the stream alone.

Desktop and Android also check for missing UDP latency replies every two seconds. If the session previously received video and replies, two seconds without replies can trigger a fresh path check even when video is still playing. This covers one-way outages where the host stops receiving input. The previous socket stays available while the new path has up to two seconds to respond.

A successful retry keeps the session, requests a fresh keyframe and retries unacknowledged input such as key or mouse button releases. A different host address, a lost TCP connection or an interrupted relay tunnel may require reconnecting. Browser sessions use WebRTC and follow a separate recovery path.

### Android notification permission

On Android 13 and later, the app asks for notification permission once when you start a session with alerts enabled. If you dismiss or deny the request, connecting again will not repeat it. You can still see enabled chat and file alerts while streaming. To enable system notifications later, open **Settings → General → Notifications**, switch on **Enable Notifications**, then tap **Manage system notifications**.

### Android microphone

Tap **Mic Off** in the floating controls to enable voice while you have control of the host. Allow recording when Android asks. The host needs virtual microphone input enabled. Muting, sending PrismLink to the background, losing control or disconnecting releases the input device. Tap the microphone again to resume after returning or reconnecting. Host audio playback is independent of this switch.

### Waiting for video on Android

If the first picture takes more than four seconds, Android shows **Waiting for video** and requests a fresh frame. Check the host's screen capture permission if the screen stays blank. If you see **Video decoder unavailable**, return to the device list, choose a different video codec in Settings and reconnect.

A still desktop can show 0 FPS while the last picture stays visible. Android continues to check the decoder for that picture even when the host sends no further frames.

### Reconnecting after an interrupted session

Android retries an unexpected disconnect up to five times. Desktop follows the automatic reconnect setting. Both clients try the configured addresses again and ask the same verified host to resume the interrupted session. The host can restore the session’s permissions for 30 seconds after an unexpected drop. If a verified resume request arrives before the old connection closes, the host retires the old session first and preserves its current restrictions. Revoking keyboard and mouse access releases held keys and buttons, except those still held by another shared controller. If the host requires fresh approval or pairing, follow the prompt. An explicit disconnect ends the session.

On Android, a change of default network triggers a fresh path check for a direct UDP stream. If the control connection drops, the app still tries once while offline in case the host is reachable locally. When Android reports a lost network, the app can then wait for a replacement until 24 seconds after detecting the disconnect. A new network wakes the retry early. If the network stays offline, the app makes one final attempt at the deadline and reports failure in the device list. This deadline limits retry scheduling, not a connection or approval already in progress.

Tap **Cancel** in the Android reconnect indicator to stop waiting or cancel a pending connection. For failover between networks, include alternate addresses in the pairing link. Android and desktop can also rediscover an interrupted private LAN host after its IP address or control port changes. If the saved paths stop answering or the control connection stalls, they check local mDNS for the same HostID, then verify the host again during TLS. This requires the host to advertise on the new LAN. Relay-only sessions stay relay-only. A host declining approval ends automatic retries.

---

## 5. Built-In Lite Web Client & Tailscale HTTPS
Browser Pointer Lock, Async Clipboard API (`image/png` + text), and `getUserMedia` microphone require a **secure context** (`https://` or `localhost`). On Tailscale, provision a trusted cert in one command:
```bash
tailscale cert my-host.tailnet-xxxx.ts.net
prismlink host --enable-web --issue-pin \
  --tls-cert my-host.tailnet-xxxx.ts.net.crt \
  --tls-key  my-host.tailnet-xxxx.ts.net.key
```

In the Web toolbar, open **Controls** and turn on **View-Only** to pause input without giving up your controller role. This releases the keys and mouse buttons held by your session. In shared control, a key or button stays down until its last holder releases it. Shortcuts such as **Alt+F4** also preserve modifiers already held by any controller.

### Gamepads in shared control

Each client numbers its own gamepads starting at zero. The host assigns a separate virtual device to each connected pad, up to the driver limit of four across all clients. If every slot is in use, disconnect an unused pad to free one. Native clients receive vibration feedback on the original local gamepad.

The Web client releases its virtual gamepads when you unplug them, hide the browser tab or turn on **View-Only**. Bring the tab back to the foreground and turn off **View-Only** to resume. The host must allow gamepad input for your session.

On Android, connect a physical controller or open **Gamepad** in **Quick Controls** to use a slot. The physical controller takes priority over the on-screen pad. If you have gamepad permission only, you can play using either input. On desktop, controlling the mouse with a gamepad also requires keyboard and mouse permission. With this feature enabled, hold Start for 700 ms to switch modes. Release Start before switching again.

---

## 6. Driverless Local ASR Voice Typing (`PRISMLINK_ASR_CMD`)
Configure any local speech-to-text CLI (e.g., `whisper.cpp`) on the desktop client without shell invocation:
```bash
export PRISMLINK_ASR_CMD="whisper-cli -m /path/to/ggml-base.bin -f {wav} --no-timestamps"
prismlink
```
Press `Ctrl+Alt+Shift+V` in-stream to open the floating Voice Typing panel. Temporary WAV recordings are written with `0600` permissions and immediately deleted upon completion or error.

---

## 7. Host System Tray, Local `/admin` Console & Desktop Launcher
- `prismlink host` stores its Ed25519 identity and paired clients under `$XDG_DATA_HOME/prismlink/host` (Windows `%LOCALAPPDATA%\PrismLink\host`, macOS `~/Library/Application Support/PrismLink/host`), independent of current working directory.
- Loopback-only management console binds at `http://127.0.0.1:48992/admin` with 30-second single-use bootstrap tokens, `HttpOnly; SameSite=Strict` cookies, DNS rebinding protection, and live per-session permissions / approval / chat controls.
- **Linux Wayland / Hybrid-GPU / NVIDIA WebKitGTK Blank Window Fix**: Set `PRISMLINK_WEBKIT_COMPAT=1 prismlink` if WebKitGTK fails to composite under hybrid GPUs. The native `prismlink stream` player renders separately from WebKitGTK.

### Sending files from the host

Enable file transfer on the host and grant the receiving controller file access. Keyboard and mouse access can stay disabled. Observers and view-only sessions cannot receive a push.

For desktop and Android clients, choose **Push File** in the admin console, enter a path on the host, and check the recipient before sending. When several sessions are connected, select one explicitly. If the recipient disconnects, select the new session before retrying. A queued file may still need acceptance on the client.

For a Web client, enable remote file browsing and place the file in the configured shared directory. The user can open **Files** and select **Pull** in the browser. Web clients only download files they request.

Integrations calling `POST /admin/api/files/send` should pass the selected `session_id` as a string alongside `path`. The ID is required when more than one session is active. A successful response means that the host queued the transfer.
