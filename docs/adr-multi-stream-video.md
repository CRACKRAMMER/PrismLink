# ADR — Profile-Deduplicated Multi-Stream Video & Multi-Controller Architecture

- **Status**: Accepted & Implemented
- **Date**: 2026-12-17
- **Scope**: `crates/host-core` (`SharedMediaHub`, `ControlArbiter`, `SharedVirtualMicMixer`, `server.rs`), `crates/client-desktop`, `packages/ui`

---

## 1. Problem Statement

Historically, PrismLink ran a single shared `VideoPipeline` per display stream (`stream_id = 0`) and enforced a single-controller-only (`Exclusive`) arbitration model:

1. **Resolution & Refresh-Rate Coupling**: When a 4K 120 Hz desktop client and a 1080p 60 Hz laptop/mobile client connected to the same Host, both were forced onto one encoder configuration. Switching presets or ABR down-scaling on one path risked mismatching the other client's display capabilities.
2. **Exclusive Takeover Friction**: In `Exclusive` mode, when the active controller exited, `auto_promote_observer_on_disconnect` previously defaulted to `false` (leaving control vacant), and even upon promotion the newly promoted client did not automatically re-apply its own preferred resolution, refresh rate, bitrate, or mouse lock state.
3. **Simultaneous Multi-Controller Collaboration**: Pair programming, remote teaching, and multi-operator workflows require an optional `Shared` control mode where multiple authorized clients operate keyboard/mouse simultaneously and their voice inputs mix cleanly into the Host's single virtual microphone (`PrismLink Virtual Microphone`) without key-release collisions or speaker routing leaks.

---

## 2. Decision: Profile-Deduplicated Multi-Stream Video

We adopt **Profile-Deduplicated Multi-Stream Video** inside `SharedMediaHub` (`crates/host-core/src/media_hub.rs`), governed by a Host setting `max_video_streams` (default `3`, configurable `1..=4`):

### 2.1 Profile Identity Key (`VideoStreamProfileKey`)
Every active video slot on `(stream_id, VideoStreamProfileKey)` is keyed by the exact hardware-encoding tuple:

```rust
pub struct VideoStreamProfileKey {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub constant_fps: bool,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub color_space: ColorSpace,
}
```

### 2.2 Allocation, Deduplication & Cap Fallback Rules
1. **Exact Match -> O(1) Zero-Copy Fan-Out**: If an incoming client (or a reconfiguring client) matches an existing `(stream_id, VideoStreamProfileKey)`, it attaches directly to that slot's `VideoSubscriberMap`. Encoded frames use `Bytes` refcounted clones (`LatestFrameQueue`, cap = 2, drop-oldest), so stalled DERP viewers never apply backpressure to LAN peers.
2. **Distinct Profile under Cap (`slots < max_video_streams`)**: `SharedMediaHub` spawns an independent zero-copy GPU `VideoPipeline` for the new profile, allowing e.g. Client A at `2560x1440@120fps HEVC` and Client B at `1920x1080@60fps H.264` to stream simultaneously at native resolution and refresh rate.
3. **Cap Reached (`slots >= max_video_streams`)**: Rather than failing with an encoder-exhaustion error (e.g., consumer NVIDIA NVENC concurrent session limits or mobile iGPU bandwidth caps), `subscribe_video_with_cap` attaches the client to the closest active slot minimized by weighted `VideoStreamProfileKey::distance_to(...)` (display match -> codec match -> color/chroma match -> resolution/FPS distance) and returns `actual_cfg` via `ActiveStreamConfigUpdate` so the client's decoder seamlessly adapts.
4. **In-Place Reconfigure Optimization**: When a session calls `ReconfigureStream` and is the **sole subscriber** on its current slot (and the target profile does not collide with an existing slot), `reconfigure_video_for_session` reconfigures that pipeline **in-place** without tearing down or swapping the UDP pacer. When sharing a slot, it cleanly detaches only the calling session and migrates it to a matching/new slot without disturbing remaining subscribers on the original slot.

### 2.3 Per-Slot ABR & Observer Stream Autonomy
- **Independent ABR per Slot**: Each slot tracks per-session `session_bitrates_kbps`. A sole subscriber drives 100% independent ABR on its encoder slot. When multiple clients share the same profile slot, `apply_slot_conservative_bitrate` applies the conservative minimum bitrate across active controllers on that slot (and prevents a DERP observer sharing a controller's slot from dragging down the LAN controller's bitrate).
- **Observer Autonomy (`max_video_streams > 1`)**: When multi-stream is enabled, Observers are permitted to adjust their **own** video resolution, refresh rate, codec, chroma, HDR10, and bitrate (`ReconfigureStream`), while host-mutating operations (`SwitchDisplay`, `VirtualDisplay`, `Audio`, `PrivacyMode`, input injection) remain strictly controller-only.
- **Single Designated WebRTC Feed**: `assign_webrtc_feed_locked` guarantees that at most one `stream_id == 0` slot (preferring H.264/AV1 over HEVC for browser compatibility) feeds the `str0m` WebRTC gateway, preventing duplicate RTP frame injection.

---

## 3. Multi-Controller Arbitration & Shared Virtual Mic Mixing

### 3.1 Hot-Switchable `control_mode` (`"exclusive"` | `"shared"`)
- **`exclusive` (default)**: One authoritative controller; `auto_promote_observer_on_disconnect` defaults to `true`. On disconnect, the earliest eligible Observer immediately receives `BecameController`, unlocks input on `client-desktop`, re-attaches local gamepads, and automatically calls `reconfigure_stream` to restore its own preferred resolution, refresh rate, and bitrate.
- **`shared` (simultaneous)**: All non-view-only connected sessions (Native + WebRTC) simultaneously hold controller privileges (`ControlArbiter::is_controller` uses an atomic fast-path + `RwLock<HashSet<u64>>`).
- **Safe Per-Session Key/Mouse Release**: `ControlArbiter` records each session's currently pressed HID keys and mouse buttons (`record_key_state` / `record_mouse_button_state`). When one controller disconnects in `shared` mode while another remains active, the Host releases **only** keys/buttons held exclusively by the departing session—never invoking `release_all_inputs()` and never interrupting live keys held by remaining peers.

### 3.2 Host-Wide `SharedVirtualMicMixer`
- Every Host instantiates one lazy on-demand `SharedVirtualMicMixer` (`48 kHz` mono, `10 ms` / `480`-sample cadence).
- While no authorized controller is actively transmitting voice, the Host does **not** hold open the virtual microphone stream; after `500 ms` of silence across all contributors, the virtual mic stops cleanly (and zeroes macOS HAL shared memory).
- Multiple concurrent controllers (Native UDP `VoiceUp` + WebRTC audio uplink) push decoded `48 kHz` mono PCM into per-session ring queues (`max 6` frames = `60 ms` latency cap). The mixer sums active contributors synchronously on a `10 ms` tick and passes the summed signal through a C1-continuous soft-knee limiter (`soft_limit_sample`, linear up to `0.85`, smooth `tanh` compression above `0.85` -> `(-1.0, 1.0)` ceiling) before injecting into the single `PrismLink Virtual Microphone`.
- In `exclusive` mode, `BecameObserver` immediately removes demoted sessions from the mixer; in `shared` mode, all authorized non-view-only speakers mix seamlessly.

---

## 4. Hardware Encoder Limits & Future Optimization Path

### 4.1 GPU Session Budgets
- **NVIDIA NVENC**: Modern consumer GeForce drivers support up to `8` concurrent NVENC sessions (older drivers: `3`–`5`). Setting `max_video_streams` default to `3` (clamped `1..=4`) stays safely inside hardware budgets while covering the vast majority of multi-device setups (e.g., 4K Desktop + 1440p Laptop + 1080p Mobile).
- **AMD AMF / Intel QSV / VA-API / Apple VideoToolbox**: Comfortably sustain `3`–`4` concurrent hardware encode contexts when resolutions are mixed.

### 4.2 Future Phase — Single-Capture Shared-Surface Fan-Out
Currently, each distinct `VideoStreamProfileKey` slot runs its own zero-copy `VideoPipeline` (capture + GPU scale/CSC + hardware encode). On platforms where desktop capture itself has noticeable overhead at 4K 120 Hz (e.g., multiple DXGI `IDXGIOutputDuplication` or ScreenCaptureKit instances), a future optimization can decouple `SharedDesktopCapture` from per-profile GPU scale+encode workers:

```text
  [1x Zero-Copy Desktop Capture (DMA-BUF / D3D11 Texture / IOSurface)]
            │
            ├──► GPU Scale/CSC + HW Encode Slot A (4K 120Hz HEVC)  ──► LAN Desktops
            ├──► GPU Scale/CSC + HW Encode Slot B (1080p 60Hz H264) ──► Laptop / WebRTC
            └──► GPU Scale/CSC + HW Encode Slot C (720p 60Hz AV1)   ──► Mobile DERP
```

Because `VideoStreamProfileKey`, `SharedMediaHub`, per-slot ABR, and `reconfigure_video_for_session` already cleanly separate subscriber profile management from encoder execution, swapping the per-slot capture source to a shared GPU frame producer requires zero protocol or client changes.
