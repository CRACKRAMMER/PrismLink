use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender};
use prismlink_media_common::{
    AudioCaptureConfig, AudioPcmFrame, CameraFrameI420, ClipboardOfferMeta, DisplayInfo,
    EncodedPacket, EncoderCapability, GamepadHapticsEvent, GamepadKind, GamepadState, MouseButton,
    StreamVideoConfig, SwEncoderTuning, VirtualMicConfig,
};
use tokio::sync::broadcast;

use crate::HostError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureConfig {
    pub display_id: u32,
    pub target_fps: u32,
    pub capture_cursor: bool,
    pub hdr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureCapabilities {
    pub backend_name: String,
    pub zero_copy_gpu: bool,
    pub supports_virtual_display: bool,
    pub supports_hdr10: bool,
    pub requires_user_permission_grant: bool,
}

/// Outcome of a single blocking `CaptureSource::acquire_frame` call on the dedicated OS media thread.
#[derive(Debug)]
pub enum CaptureEvent<F> {
    /// New platform-native GPU frame handle (DMA-BUF / D3D11Texture2D / IOSurface).
    Frame(F),
    /// No screen damage within timeout (drives static-frame downclocking without burning GPU/bandwidth).
    Timeout,
    /// Display mode/resolution changed; caller should reconfigure compute/encoder cleanly.
    ModeChanged(DisplayInfo),
    /// Capture session invalidated (e.g., Wayland compositor restart, DXGI Desktop Duplication lost).
    SourceLost,
}

/// Platform-native zero-copy screen capture source (sync blocking, dedicated OS media thread).
///
/// Phase 5 virtual displays (KDE `stream_virtual_output`, Windows IDD/SudoVDA, macOS `CGVirtualDisplay`)
/// plug directly into this trait without modifying `host-core`.
pub trait CaptureSource {
    /// Platform-native GPU frame handle (`LinuxDmaBufFrame`, `DxgiTextureFrame`, `MacIoSurfaceFrame`).
    /// Deliberately NOT required to be `Send` so GPU contexts stay pinned to the media thread.
    type Frame;

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError>;
    fn configure(&mut self, config: CaptureConfig) -> Result<(), HostError>;
    fn acquire_frame(&mut self, timeout: Duration) -> Result<CaptureEvent<Self::Frame>, HostError>;
    fn capabilities(&self) -> CaptureCapabilities;
}

/// Platform-native hardware video encoder consuming GPU frames with zero CPU readback.
pub trait VideoEncoder {
    type InputFrame;

    fn configure(&mut self, config: StreamVideoConfig) -> Result<(), HostError>;
    fn encode(
        &mut self,
        frame: Self::InputFrame,
        force_idr: bool,
    ) -> Result<Vec<EncodedPacket>, HostError>;
    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError>;
    fn request_idr(&mut self);
    fn supported_codecs(&self) -> Vec<EncoderCapability>;
}

/// Outcome of one closed-loop capture -> GPU compute -> hardware encode tick inside `VideoPipeline`.
#[derive(Debug)]
pub enum PipelineStep {
    Encoded(EncodedPacket),
    Idle,
    TopologyChanged(DisplayInfo),
    RecoverableReset,
}

/// Platform-internal zero-copy closed loop (Capture -> GPU Compute Color/HDR/4:4:4 -> HW Encoder).
///
/// Runs synchronously on a dedicated high-priority OS media thread owned by `host-core`.
/// Only platform-agnostic `EncodedPacket` bytes ever cross out of the platform crate.
pub trait VideoPipeline {
    fn backend_name(&self) -> &'static str;
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError>;
    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError>;
    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError>;
    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError>;
}

/// Thread-safe factory moved into `host-core`'s dedicated OS media thread to construct the
/// thread-pinned (`!Send`) `VideoPipeline` right on the media thread.
pub trait VideoPipelineFactory: Send + Sync {
    fn create_pipeline(
        &self,
        initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError>;
    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError>;
    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability>;

    /// Apply updated encoder preference / SW tuning (takes effect on next pipeline start/reconfigure).
    fn update_encoder_tuning(&self, _tuning: SwEncoderTuning) {}

    /// Switch active capture display by `display_id` without dropping the streaming session.
    fn select_display(&self, _display_id: u32) -> Result<(), HostError> {
        Ok(())
    }

    /// Create an independent `VideoPipeline` capturing `display_id` (enables simultaneous
    /// multi-monitor multi-window streaming over multiplexed `stream_id = 0..=3`).
    fn create_pipeline_for_display(
        &self,
        display_id: u32,
        mut initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        initial.display_id = display_id;
        self.create_pipeline(initial)
    }
}

/// Real-time OS cursor visibility / confinement probe reported by Host for Smart Hybrid mouse mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorCaptureSnapshot {
    pub pointer_locked_or_hidden: bool,
    pub cursor_visible: bool,
    pub cursor_confined: bool,
}

/// Cross-platform input injection (Linux libei/KWin/Mutter/Portal | Win SendInput | macOS CGEventPost).
pub trait InputInjector: Send + Sync {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError>;
    fn move_mouse_absolute(
        &self,
        norm_x: f32,
        norm_y: f32,
        display_id: u32,
    ) -> Result<(), HostError>;
    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError>;
    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError>;
    /// Inject a USB HID keyboard usage code press/release.
    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError>;
    /// Release any keyboard keys or modifiers currently tracked as held so client disconnects
    /// can never leave stuck modifiers across subsequent sessions.
    fn release_all_keys(&self) -> Result<(), HostError> {
        Ok(())
    }
    /// Release any mouse buttons currently tracked as held (left/right/middle/side) so control
    /// handoffs and disconnects can never leave a mouse button stuck down.
    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        Ok(())
    }
    /// Atomically release all held keyboard keys, modifiers, and mouse buttons.
    fn release_all_inputs(&self) -> Result<(), HostError> {
        let r1 = self.release_all_keys();
        let r2 = self.release_all_mouse_buttons();
        r1.and(r2)
    }
    /// Query OS cursor visibility / pointer confinement for Smart Hybrid mouse auto-switching.
    /// Returns `None` when the active platform session does not expose cursor visibility.
    fn query_cursor_capture_state(&self) -> Option<CursorCaptureSnapshot> {
        None
    }
    /// Inject UTF-8 text directly into the active focused window (driverless local ASR voice typing).
    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError>;
    /// Handle platform-specific special key actions (such as Android navigation, volume, power,
    /// notification shade, or physical screen-off toggle). Returns `Ok(true)` if consumed by the
    /// platform backend, or `Ok(false)` to fall back to standard HID chord synthesis.
    fn inject_special_action(
        &self,
        _action: prismlink_protocol::proto::SpecialKeyAction,
    ) -> Result<bool, HostError> {
        Ok(false)
    }
}

/// Cross-platform virtual gamepad injection (`inputtino` on Linux, `ViGEmBus` on Windows,
/// graceful `Unsupported` degradation on macOS).
pub trait GamepadInjector: Send + Sync {
    fn is_supported(&self) -> bool;
    fn max_slots(&self) -> u8;
    fn attach(&self, slot: u8, kind: GamepadKind) -> Result<(), HostError>;
    fn detach(&self, slot: u8) -> Result<(), HostError>;
    fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError>;
    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent>;
}

/// Readiness report for the Host's virtual microphone driver/node (drives onboarding UI hints).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualMicStatus {
    Ready { device_name: String },
    MissingDriver { guidance: String },
    PermissionRequired { guidance: String },
}

/// Handle controlling a running OS audio capture or virtual-mic playback thread.
pub trait AudioStreamHandle: Send {
    fn stop(self: Box<Self>);
}

/// Dedicated OS-thread audio backend (system loopback downlink + virtual microphone uplink).
pub trait AudioBackend: Send + Sync {
    fn start_system_capture(
        &self,
        config: AudioCaptureConfig,
        pcm_tx: Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError>;

    fn start_virtual_mic(
        &self,
        config: VirtualMicConfig,
        pcm_rx: Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError>;

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus;

    fn list_output_devices(&self) -> Vec<String> {
        vec!["Default Output".to_owned()]
    }

    fn list_input_devices(&self) -> Vec<String> {
        vec!["Default Input".to_owned()]
    }
}

/// Readiness report for the Host's virtual camera node (Linux PipeWire `Video/Source`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualCameraStatus {
    Ready { device_name: String },
    Unsupported { guidance: String },
}

/// Cross-platform virtual camera backend injected from client uplink video (`ChannelId::CameraUplink`
/// or WebRTC uplink track):
/// - Linux: Zero-`sudo` PipeWire user-space `Video/Source` (`PW_DIRECTION_OUTPUT`)
/// - Windows: DirectShow / MediaFoundation Virtual Camera (reserved)
/// - macOS: CoreMediaIO Camera Extension (reserved)
pub trait VirtualCameraBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn status(&self) -> VirtualCameraStatus;
    fn start(&self, width: u32, height: u32, fps: u32) -> Result<(), HostError>;
    fn push_frame_i420(&self, frame: &CameraFrameI420) -> Result<(), HostError>;
    /// Decode an incoming H.264/VP8 Annex-B uplink packet and push it into the virtual camera node.
    fn push_encoded_packet(
        &self,
        codec: prismlink_media_common::VideoCodec,
        payload: &[u8],
        pts_us: u64,
    ) -> Result<(), HostError> {
        let _ = (codec, payload, pts_us);
        Ok(())
    }
    fn stop(&self);
    fn frames_pushed(&self) -> u64 {
        0
    }
}

/// Default no-op virtual camera backend for platforms/headless environments without PipeWire video.
#[derive(Default)]
pub struct NoopVirtualCameraBackend;

impl VirtualCameraBackend for NoopVirtualCameraBackend {
    fn is_supported(&self) -> bool {
        false
    }

    fn status(&self) -> VirtualCameraStatus {
        VirtualCameraStatus::Unsupported {
            guidance: "Virtual camera backend not active on this platform".to_owned(),
        }
    }

    fn start(&self, _width: u32, _height: u32, _fps: u32) -> Result<(), HostError> {
        Ok(())
    }

    fn push_frame_i420(&self, _frame: &CameraFrameI420) -> Result<(), HostError> {
        Ok(())
    }

    fn stop(&self) {}
}

/// Callback invoked by OS delayed-rendering clipboard APIs when a local app actually pastes.
#[async_trait]
pub trait ClipboardLazyFetcher: Send + Sync {
    async fn fetch_mime(&self, offer_id: u64, mime_type: &str) -> Result<Bytes, HostError>;
}

/// Platform clipboard backend (Linux ext-data-control/Mutter/Portal | Win delayed render | macOS NSPasteboard).
#[async_trait]
pub trait ClipboardBackend: Send + Sync {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError>;

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError>;

    /// A lazy read may race a new copy. Bind it to the announced MIME and digest,
    /// including Wayland's multiple aliases for the same UTF-8 text.
    async fn read_offered_mime(
        &self,
        offer: &ClipboardOfferMeta,
        mime_type: &str,
    ) -> Result<Bytes, HostError> {
        let text = |mime: &str| {
            matches!(
                mime,
                "text/plain;charset=utf-8" | "text/plain" | "UTF8_STRING"
            )
        };
        if !offer.formats.iter().any(|format| {
            format.mime_type == mime_type || (text(&format.mime_type) && text(mime_type))
        }) {
            return Err(HostError::Clipboard("clipboard format not offered".into()));
        }
        let bytes = self.read_local_mime(mime_type).await?;
        if prismlink_media_common::sha256_bytes(&bytes) != offer.sha256_hash {
            return Err(HostError::Clipboard("clipboard offer expired".into()));
        }
        Ok(bytes)
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta>;
}

/// Specification for creating a dynamic compositor/virtual display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplaySpec {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub hdr: bool,
}

/// Newly created virtual display metadata plus an optional updated `VideoPipelineFactory`
/// (e.g. KDE Plasma 6 `stream_virtual_output_with_description` binds a fresh PipeWire node ID).
pub struct CreatedVirtualDisplay {
    pub display: DisplayInfo,
    pub override_video_factory: Option<Arc<dyn VideoPipelineFactory>>,
}

/// Cross-platform dynamic virtual display backend:
/// - Linux KDE Plasma 6: `zkde_screencast_unstable_v1::stream_virtual_output_with_description`
/// - Windows: Indirect Display Driver (IDD / SudoVDA) + `ChangeDisplaySettingsExW`
/// - macOS: CoreGraphics `CGVirtualDisplay`
pub trait VirtualDisplayBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn create_virtual_display(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError>;
    fn destroy_virtual_display(&self, display_id: u32) -> Result<(), HostError>;
}

/// Cross-platform Host privacy mode backend (physical screen DPMS blanking + optional physical input lock).
/// Implementations MUST be RAII-safe so DPMS & input devices are unconditionally restored on drop/disconnect.
pub trait PrivacyModeBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn set_privacy_mode(
        &self,
        black_screen: bool,
        lock_physical_input: bool,
    ) -> Result<String, HostError>;
    fn restore(&self);
}

#[derive(Default)]
pub struct NoopPrivacyModeBackend;

impl PrivacyModeBackend for NoopPrivacyModeBackend {
    fn is_supported(&self) -> bool {
        false
    }

    fn set_privacy_mode(
        &self,
        _black_screen: bool,
        _lock_physical_input: bool,
    ) -> Result<String, HostError> {
        Ok("privacy backend noop".to_owned())
    }

    fn restore(&self) {}
}

/// Platform-specific lock-screen auto-unlock backend (e.g. Linux `systemd-logind`
/// `UnlockSession` via opt-in Polkit rule).
///
/// Security invariant: callers MUST only invoke `unlock_active_session()` after full
/// authentication of an already-paired, non-view-only client when `auto_unlock_on_connect`
/// is explicitly enabled on the Host.
pub trait SessionUnlocker: Send + Sync {
    /// Attempt to unlock the active graphical user session if currently locked.
    /// Returns `Ok(true)` if an unlock was performed, `Ok(false)` if already unlocked / N/A.
    fn unlock_active_session(&self) -> Result<bool, HostError>;
}

#[derive(Default)]
pub struct NoopSessionUnlocker;

impl SessionUnlocker for NoopSessionUnlocker {
    fn unlock_active_session(&self) -> Result<bool, HostError> {
        Ok(false)
    }
}

/// Diagnostic check item reported by each platform during Host startup & Client environment health checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformHealthItem {
    pub component: String,
    pub ok: bool,
    pub detail: String,
}

/// Complete platform backend bundle supplied by `host-linux`, `host-windows`, or `host-macos`.
pub struct HostPlatformBundle {
    pub platform_os: &'static str,
    pub video_factory: Arc<dyn VideoPipelineFactory>,
    pub input: Arc<dyn InputInjector>,
    pub gamepad: Arc<dyn GamepadInjector>,
    pub audio: Arc<dyn AudioBackend>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub health_checks: Vec<PlatformHealthItem>,
}
