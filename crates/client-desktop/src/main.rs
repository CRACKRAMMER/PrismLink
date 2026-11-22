mod camera;
mod decoder;
mod fonts;
mod hotkeys;
mod hud_snapshot;
mod ipc;
mod renderer;
mod theme;
mod ui;
#[cfg(target_os = "linux")]
mod vulkan_dmabuf;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use clap::Parser;
use egui_wgpu::ScreenDescriptor;
use prismlink_client_core::{
    ActiveClientSession, ChromaPreference, ClientClipboardEvent, ClientFileTransferEvent,
    ClientSettings, CodecPreference, ConnectOptions, ConnectOutcome, DecoderPreference,
    DisplayWindowMode, KnownHostStore, MicInputMode, MouseMode, RenderBackendPreference,
    connect_to_host, default_client_settings_path, discover_unified_hosts, wake_host_wol,
};
use prismlink_media_common::{
    AudioChannelLayout, AudioDspConfig, ChromaSubsampling, ClipboardFormatMeta, ColorSpace,
    GamepadKind, LocalAsrEngine, ScenePreset, SubprocessLocalAsrEngine, VideoCodec,
    VoiceActivityDetector, VoiceSegmenter, apply_soft_clip_gain, compute_rms_dbfs, sha256_bytes,
};
use prismlink_net::{DEFAULT_UDP_PORT, format_mac};
use prismlink_protocol::{DiscreteEventKind, IdentityKeypair, proto::RemotePowerAction};
use sdl3::audio::{AudioFormat, AudioSpec, AudioStreamOwner};
use sdl3::event::{Event, WindowEvent};
use sdl3::gamepad::{Axis as GpAxis, Button as GpButton, Gamepad, GamepadType};
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Keycode, Mod, Scancode};
use sdl3::mouse::MouseButton as SdlMouseButton;
use sdl3::sensor::SensorType;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::camera::CameraUplinkPumper;
use crate::decoder::{MappedPlanesView, PixelLayout, VideoDecoder};
use crate::fonts::BackgroundCjkFontLoader;
use crate::hotkeys::{HotkeyAction, HotkeyMatcher};
use crate::ipc::{IpcBridge, IpcCommand, IpcEvent};
use crate::renderer::{EguiOverlayFrame, WgpuVideoRenderer};
use crate::theme::{HudDrawerTab, HudLocale, HudPosition, HudTheme, OsdDisplayMode};
use crate::ui::{
    ConnectedGamepadInfo, DashboardState, FileTransferUiItem, InStreamUiContext, PinModalState,
    UiAction, VoiceInputMode, VoiceTypingState, apply_hud_theme_style,
};

#[derive(Debug, Parser)]
#[command(
    name = "prismlink-client",
    about = "PrismLink ultra-low-latency desktop client"
)]
struct ClientCli {
    /// Direct connect to `host:tcp_port` bypassing the Dashboard for rapid dev/benchmark loops.
    #[arg(long)]
    connect: Option<String>,

    /// Host UDP port when using `--connect` (default: 48990).
    #[arg(long, default_value_t = DEFAULT_UDP_PORT)]
    udp_port: u16,

    /// Optional 6-digit pairing PIN when using `--connect`.
    #[arg(long)]
    pin: Option<String>,

    /// Scene preset (`fps`, `studio`, `eco`).
    #[arg(long, default_value = "fps")]
    preset: String,

    /// Preferred codec (`auto`, `hevc`, `h264`, `av1`).
    #[arg(long, default_value = "auto")]
    codec: String,

    /// Video decoder backend override (`auto`, `vaapi`, `vulkan`, `software`).
    #[arg(long)]
    decoder: Option<String>,

    /// GPU render backend override (`auto`, `vulkan`, `compatibility`).
    #[arg(long)]
    render_backend: Option<String>,

    /// Preferred downlink surround audio layout (`2.0`, `5.1`, `7.1`).
    #[arg(long, default_value = "2.0")]
    audio_layout: String,

    /// Explicit video bitrate target in kbps (optional override).
    #[arg(long)]
    bitrate_kbps: Option<u32>,

    /// Request 10-bit BT.2020 HDR10 PQ video stream when supported by Host.
    #[arg(long, default_value_t = false)]
    hdr10: bool,

    /// Request 4:4:4 chroma subsampling (HW 4:4:4 when available, otherwise SW 4:4:4 Sharp Text <=60fps).
    #[arg(long, default_value_t = false)]
    yuv444: bool,

    #[arg(long, default_value_t = 2560)]
    width: u32,

    #[arg(long, default_value_t = 1440)]
    height: u32,

    #[arg(long, default_value_t = 120)]
    fps: u32,

    /// Mute remote Host PC speakers while streaming (restored on disconnect).
    #[arg(long, default_value_t = false)]
    mute_host_speakers: bool,

    /// Enable synthetic 720p30 camera uplink during headless benchmark / streaming verification.
    #[arg(long, default_value_t = false)]
    camera_test_pattern: bool,

    /// Send a local file to Host during headless benchmark / verification and verify SHA-256.
    #[arg(long)]
    send_file: Option<PathBuf>,

    /// Run a dynamic mid-stream bitrate reconfigure check during headless benchmark.
    #[arg(long)]
    reconfigure_bitrate_kbps: Option<u32>,

    /// Run headless decode benchmark for N frames (requires `--connect`) and print real latency stats.
    #[arg(long)]
    benchmark_frames: Option<u32>,

    /// Controlled JSON-Lines stdin/stdout IPC mode launched by `apps/desktop-launcher` (Tauri v2).
    /// All logs are directed strictly to stderr; PIN travels only via stdin.
    #[arg(long, default_value_t = false)]
    session_ipc: bool,

    /// HUD color theme (`system`, `dark`, or `light`).
    #[arg(long, default_value = "system")]
    theme: String,

    /// HUD language (`system`, `zh-CN`, or `en`).
    #[arg(long, default_value = "system")]
    locale: String,

    /// Render offscreen wgpu PNG visual snapshots of all HUD states into `<DIR>` and exit.
    #[arg(long)]
    dump_hud_snapshots: Option<std::path::PathBuf>,
}

fn parse_preset(s: &str) -> ScenePreset {
    match s.to_ascii_lowercase().as_str() {
        "studio" | "444" | "sharp_office" => ScenePreset::Studio444,
        "eco" | "mobile" | "mobile_saver" => ScenePreset::MobileEco,
        _ => ScenePreset::FpsEsports,
    }
}

fn parse_codec_pref(s: &str) -> (VideoCodec, bool) {
    match s.to_ascii_lowercase().as_str() {
        "h264" | "avc" => (VideoCodec::H264, false),
        "hevc" | "h265" => (VideoCodec::Hevc, false),
        "av1" => (VideoCodec::Av1, false),
        _ => (VideoCodec::Hevc, true), // Auto -> honor Host primary advertised codec (libx264 on no-GPU VM!)
    }
}

fn parse_audio_layout(s: &str) -> AudioChannelLayout {
    match s.to_ascii_lowercase().as_str() {
        "5.1" | "51" | "surround51" => AudioChannelLayout::Surround51,
        "7.1" | "71" | "surround71" => AudioChannelLayout::Surround71,
        _ => AudioChannelLayout::Stereo20,
    }
}

fn settings_to_dsp_config(s: &ClientSettings) -> AudioDspConfig {
    s.audio.dsp_config()
}

fn remap_scancode_for_input_settings(sc: Scancode, settings: &ClientSettings) -> u16 {
    let raw = sc as u16;
    let mut mapped = raw;
    if settings.input.swap_cmd_ctrl {
        mapped = match mapped {
            0xE0 => 0xE3, // LCtrl -> LGui
            0xE3 => 0xE0, // LGui -> LCtrl
            0xE4 => 0xE7, // RCtrl -> RGui
            0xE7 => 0xE4, // RGui -> RCtrl
            other => other,
        };
    }
    if settings.input.swap_opt_alt {
        mapped = match mapped {
            0xE2 => 0xE3, // LAlt -> LGui
            0xE6 => 0xE7, // RAlt -> RGui
            other => other,
        };
    }
    mapped
}

fn sdl_button_to_wire(btn: SdlMouseButton, swap_lr: bool) -> Option<u8> {
    match btn {
        SdlMouseButton::Left => Some(if swap_lr { 3 } else { 1 }),
        SdlMouseButton::Middle => Some(2),
        SdlMouseButton::Right => Some(if swap_lr { 1 } else { 3 }),
        SdlMouseButton::X1 => Some(4),
        SdlMouseButton::X2 => Some(5),
        _ => None,
    }
}

fn parse_decoder_pref(s: &str) -> DecoderPreference {
    match s.to_ascii_lowercase().as_str() {
        "vaapi" | "hardware" | "hw" => DecoderPreference::Vaapi,
        "vulkan" | "vulkan_video" | "vk" => DecoderPreference::Vulkan,
        "software" | "sw" => DecoderPreference::Software,
        _ => DecoderPreference::Auto,
    }
}

fn parse_render_backend(s: &str) -> RenderBackendPreference {
    match s.to_ascii_lowercase().as_str() {
        "vulkan" | "vk" => RenderBackendPreference::Vulkan,
        "compatibility" | "compat" | "gl" | "opengl" => RenderBackendPreference::Compatibility,
        _ => RenderBackendPreference::Auto,
    }
}

/// Compute HiDPI `pixels_per_point`, logical `egui` screen size, and SDL-to-egui coordinate scale
/// so `screen_rect`, `ScreenDescriptor`, `tessellate`, and mouse events stay in one exact coordinate space.
fn compute_egui_hidpi_geometry(
    win_w: u32,
    win_h: u32,
    pix_w: u32,
    pix_h: u32,
) -> (f32, f32, f32, f32, f32) {
    let pw = pix_w.max(1) as f32;
    let ph = pix_h.max(1) as f32;
    let ww = win_w.max(1) as f32;
    let wh = win_h.max(1) as f32;
    let ppp = if win_w > 0 { (pw / ww).max(1.0) } else { 1.0 };
    let rect_w = pw / ppp;
    let rect_h = ph / ppp;
    let scale_x = rect_w / ww;
    let scale_y = rect_h / wh;
    (ppp, rect_w, rect_h, scale_x, scale_y)
}

/// Rate-limiting and error deduplication gate for SDL3 microphone device probing.
#[derive(Debug)]
struct MicRetryGate {
    cooldown: Duration,
    last_failed_at: Option<Instant>,
    last_error_logged: Option<String>,
}

impl MicRetryGate {
    fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            last_failed_at: None,
            last_error_logged: None,
        }
    }

    fn should_attempt(&self, now: Instant) -> bool {
        match self.last_failed_at {
            Some(prev) => now.saturating_duration_since(prev) >= self.cooldown,
            None => true,
        }
    }

    fn on_success(&mut self) {
        self.last_failed_at = None;
        self.last_error_logged = None;
    }

    /// Record a failed probe attempt; returns `true` only when the warning should be logged.
    fn on_failure(&mut self, now: Instant, err_msg: &str) -> bool {
        self.last_failed_at = Some(now);
        if self.last_error_logged.as_deref() == Some(err_msg) {
            false
        } else {
            self.last_error_logged = Some(err_msg.to_owned());
            true
        }
    }
}

fn set_sdl_window_icon(window: &mut sdl3::video::Window) {
    const ICON_PNG: &[u8] =
        include_bytes!("../../../apps/desktop-launcher/src-tauri/icons/128x128.png");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let Ok(mut reader) = decoder.read_info() else {
        return;
    };
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let Ok(info) = reader.next_frame(&mut buf) else {
        return;
    };
    if info.color_type != png::ColorType::Rgba || info.width == 0 || info.height == 0 {
        return;
    }
    let pitch = info.width * 4;
    if buf.len() < (pitch * info.height) as usize {
        return;
    }
    if let Ok(surf) = sdl3::surface::Surface::from_data(
        &mut buf[..(pitch * info.height) as usize],
        info.width,
        info.height,
        pitch,
        sdl3::pixels::PixelFormat::RGBA32,
    ) {
        let _ = window.set_icon(&surf);
    }
}

/// Low-latency SDL3 multi-channel (`2.0`/`5.1`/`7.1`, 48kHz F32) speaker output.
struct SdlAudioPlayer {
    audio: sdl3::AudioSubsystem,
    stream: Option<AudioStreamOwner>,
    channels: u16,
    muted: bool,
    volume: f32,
    scratch: Vec<f32>,
}

impl SdlAudioPlayer {
    fn new(audio: sdl3::AudioSubsystem) -> Self {
        Self {
            audio,
            stream: None,
            channels: 0,
            muted: false,
            volume: 1.0,
            scratch: Vec::with_capacity(4096),
        }
    }

    fn ensure_channels(&mut self, channels: u16) {
        if self.channels == channels && self.stream.is_some() {
            return;
        }
        self.stream = None;
        let spec = AudioSpec {
            freq: Some(48_000),
            channels: Some(i32::from(channels.max(1))),
            format: Some(AudioFormat::f32_sys()),
        };
        match self
            .audio
            .open_playback_device(&spec)
            .and_then(|dev| dev.open_device_stream(Some(&spec)))
        {
            Ok(stream) => {
                if let Err(e) = stream.resume() {
                    warn!(error = %e, channels, "SDL3 AudioStream resume failed");
                } else {
                    info!(
                        channels,
                        freq = 48_000,
                        "SDL3 multi-channel audio stream active"
                    );
                }
                self.stream = Some(stream);
                self.channels = channels;
            }
            Err(e) => {
                warn!(error = %e, channels, "SDL3 audio playback device unavailable");
                self.channels = 0;
            }
        }
    }

    fn push_pcm(&mut self, channels: u16, samples: &[f32]) -> f32 {
        self.ensure_channels(channels);
        let Some(stream) = &self.stream else {
            return 0.0;
        };

        // Guard against unbounded audio queue drift (cap ~80ms = 48000 * 0.08 * ch * 4B)
        let bytes_per_ms = 48.0 * f32::from(channels.max(1)) * 4.0;
        if let Ok(queued) = stream.queued_bytes()
            && queued as f32 > bytes_per_ms * 80.0
        {
            let _ = stream.clear();
        }

        if self.muted || self.volume <= 0.001 {
            self.scratch.clear();
            self.scratch.resize(samples.len(), 0.0);
            let _ = stream.put_data_f32(&self.scratch);
        } else if (self.volume - 1.0).abs() < 0.005 {
            let _ = stream.put_data_f32(samples);
        } else {
            self.scratch.clear();
            self.scratch.extend_from_slice(samples);
            // Smooth 0–200% gain with tanh soft-clipping above 100% (prevents harsh digital clipping!)
            apply_soft_clip_gain(&mut self.scratch, self.volume.clamp(0.0, 2.0));
            let _ = stream.put_data_f32(&self.scratch);
        }

        stream
            .queued_bytes()
            .map(|b| (b.max(0) as f32) / bytes_per_ms)
            .unwrap_or(0.0)
    }

    fn clear(&mut self) {
        if let Some(stream) = &self.stream {
            let _ = stream.clear();
        }
    }
}

/// Lazy-initialized SDL3 48 kHz mono F32 microphone capture for full-duplex Virtual Mic & Local ASR.
struct SdlMicRecorder {
    audio: sdl3::AudioSubsystem,
    stream: Option<AudioStreamOwner>,
    active: bool,
    scratch: Vec<f32>,
    retry_gate: MicRetryGate,
}

impl SdlMicRecorder {
    fn new(audio: sdl3::AudioSubsystem) -> Self {
        Self {
            audio,
            stream: None,
            active: false,
            scratch: vec![0.0f32; 1920],
            retry_gate: MicRetryGate::new(Duration::from_secs(5)),
        }
    }

    fn ensure_started(&mut self) -> bool {
        if let Some(stream) = &self.stream {
            if !self.active {
                let _ = stream.clear();
                let _ = stream.resume();
                self.active = true;
            }
            return true;
        }
        let now = Instant::now();
        if !self.retry_gate.should_attempt(now) {
            return false;
        }
        let spec = AudioSpec {
            freq: Some(48_000),
            channels: Some(1),
            format: Some(AudioFormat::f32_sys()),
        };
        match self
            .audio
            .open_recording_device(&spec)
            .and_then(|dev| dev.open_device_stream(Some(&spec)))
        {
            Ok(stream) => {
                if let Err(e) = stream.resume() {
                    let msg = e.to_string();
                    if self.retry_gate.on_failure(now, &msg) {
                        warn!(error = %msg, "SDL3 microphone AudioStream resume failed");
                    }
                    return false;
                }
                info!("SDL3 48kHz mono microphone capture active");
                self.retry_gate.on_success();
                self.stream = Some(stream);
                self.active = true;
                true
            }
            Err(e) => {
                let msg = e.to_string();
                if self.retry_gate.on_failure(now, &msg) {
                    warn!(error = %msg, "SDL3 recording device unavailable (suppressing repeat logs; retrying every 5s)");
                }
                false
            }
        }
    }

    fn pause_and_clear(&mut self) {
        if self.active
            && let Some(stream) = &self.stream
        {
            let _ = stream.pause();
            let _ = stream.clear();
            self.active = false;
        }
    }

    fn drain_mono_48k(&mut self, out: &mut Vec<f32>) {
        out.clear();
        let Some(stream) = &mut self.stream else {
            return;
        };
        loop {
            let avail = stream.available_bytes().unwrap_or(0);
            if avail < 4 {
                break;
            }
            let want = ((avail as usize) / 4).min(self.scratch.len());
            match stream.read_f32_samples(&mut self.scratch[..want]) {
                Ok(n) if n > 0 => out.extend_from_slice(&self.scratch[..n]),
                _ => break,
            }
            if out.len() >= 9600 {
                break;
            }
        }
    }
}

/// Bidirectional SHA-256 anti-loop lazy-fetch clipboard bridge between SDL3 and `ActiveClientSession`.
struct ClientClipboardBridge {
    enabled: bool,
    last_local_hash: Option<[u8; 32]>,
    cached_local_utf8: Vec<u8>,
    last_poll: Instant,
    status: String,
}

impl ClientClipboardBridge {
    fn new() -> Self {
        Self {
            enabled: true,
            last_local_hash: None,
            cached_local_utf8: Vec::new(),
            last_poll: Instant::now() - Duration::from_secs(1),
            status: "Idle (Lazy)".to_owned(),
        }
    }

    fn reset(&mut self) {
        self.last_local_hash = None;
        self.cached_local_utf8.clear();
        self.status = "Idle (Lazy)".to_owned();
    }

    fn poll_and_sync(&mut self, video: &sdl3::VideoSubsystem, sess: &ActiveClientSession) {
        if !self.enabled {
            return;
        }
        // 1. Drain clipboard protocol events from Host
        while let Ok(ev) = sess.clipboard_rx.try_recv() {
            match ev {
                ClientClipboardEvent::RemoteOffer(meta) => {
                    let text_fmt = meta.formats.iter().find(|f| {
                        f.mime_type == "text/plain;charset=utf-8" || f.mime_type == "text/plain"
                    });
                    if let Some(fmt) = text_fmt {
                        if fmt.byte_len <= 2 * 1024 * 1024 {
                            sess.request_remote_clipboard_mime(
                                meta.offer_id,
                                fmt.mime_type.clone(),
                            );
                            self.status = format!("Pulling {}B...", fmt.byte_len);
                        } else {
                            self.status = format!("Host offer {}B (lazy)", fmt.byte_len);
                        }
                    } else if let Some(first) = meta.formats.first() {
                        self.status = format!("Host {} ({}B)", first.mime_type, first.byte_len);
                    }
                }
                ClientClipboardEvent::RemoteFetchRequest {
                    offer_id,
                    mime_type,
                    ..
                } => {
                    let data = Bytes::from(self.cached_local_utf8.clone());
                    let sz = data.len();
                    sess.send_local_clipboard_data(offer_id, mime_type, data);
                    self.status = format!("Sent {sz}B to Host");
                }
                ClientClipboardEvent::RemoteFetchCompleted {
                    mime_type, data, ..
                } => {
                    if let Ok(text) = std::str::from_utf8(&data) {
                        // Record SHA-256 BEFORE updating local SDL clipboard to prevent echo loop!
                        let hash = sha256_bytes(&data);
                        self.last_local_hash = Some(hash);
                        self.cached_local_utf8 = data.to_vec();
                        if let Err(e) = video.clipboard().set_clipboard_text(text) {
                            warn!(error = %e, mime = %mime_type, "SDL3 set_clipboard_text failed");
                        } else {
                            self.status = format!("Synced {}B from Host", data.len());
                        }
                    }
                }
                ClientClipboardEvent::RemoteFetchCancelled { reason, .. } => {
                    self.status = format!("Cancelled ({reason})");
                }
            }
        }

        // 2. Periodically check local SDL3 clipboard (every 250ms) and send lightweight SHA-256 Offer
        if self.last_poll.elapsed() >= Duration::from_millis(250) {
            self.last_poll = Instant::now();
            let cb = video.clipboard();
            if cb.has_clipboard_text()
                && let Ok(text) = cb.clipboard_text()
                && !text.is_empty()
            {
                let bytes = text.into_bytes();
                let hash = sha256_bytes(&bytes);
                if self.last_local_hash != Some(hash) {
                    let byte_size = bytes.len() as u64;
                    self.last_local_hash = Some(hash);
                    self.cached_local_utf8 = bytes;
                    let offered = sess.offer_local_clipboard(
                        hash,
                        vec![ClipboardFormatMeta {
                            mime_type: "text/plain;charset=utf-8".to_owned(),
                            byte_len: byte_size,
                        }],
                    );
                    if offered {
                        self.status = format!("Offered {byte_size}B");
                    }
                }
            }
        }
    }
}

struct OpenGamepadSlot {
    joystick_id: JoystickId,
    pad: Gamepad,
    name: String,
    kind: GamepadKind,
    has_imu: bool,
    last_buttons: u32,
    last_analog: (i16, i16, i16, i16, u16, u16),
    last_imu_sent: Instant,
}

/// Manages up to 4 hot-pluggable SDL3 gamepads with 6-axis IMU + dual-motor & trigger rumble.
struct SdlGamepadManager {
    subsystem: sdl3::GamepadSubsystem,
    slots: [Option<OpenGamepadSlot>; 4],
}

impl SdlGamepadManager {
    fn new(subsystem: sdl3::GamepadSubsystem) -> Self {
        let mut mgr = Self {
            subsystem,
            slots: [None, None, None, None],
        };
        if let Ok(ids) = mgr.subsystem.gamepads() {
            for id in ids {
                let _ = mgr.on_added(id);
            }
        }
        mgr
    }

    fn map_gamepad_kind(gt: GamepadType) -> GamepadKind {
        match gt {
            GamepadType::PS5 => GamepadKind::DualSense,
            GamepadType::NintendoSwitchPro
            | GamepadType::NintendoSwitchJoyconLeft
            | GamepadType::NintendoSwitchJoyconRight
            | GamepadType::NintendoSwitchJoyconPair => GamepadKind::SwitchPro,
            _ => GamepadKind::Xbox360,
        }
    }

    fn on_added(&mut self, id: JoystickId) -> Option<(u8, GamepadKind)> {
        if self.slots.iter().flatten().any(|s| s.joystick_id == id) {
            return None;
        }
        let slot_idx = self.slots.iter().position(Option::is_none)?;
        let pad = match self.subsystem.open(id) {
            Ok(p) => p,
            Err(e) => {
                warn!(error = %e, "Failed to open SDL3 gamepad");
                return None;
            }
        };
        let name = pad
            .name()
            .unwrap_or_else(|| format!("Gamepad #{}", slot_idx + 1));
        let kind = Self::map_gamepad_kind(pad.r#type());
        let gyro_ok = pad.sensor_set_enabled(SensorType::Gyroscope, true).is_ok();
        let accel_ok = pad
            .sensor_set_enabled(SensorType::Accelerometer, true)
            .is_ok();
        let has_imu = gyro_ok && accel_ok;
        info!(
            slot = slot_idx,
            name = %name,
            ?kind,
            has_imu,
            "SDL3 gamepad attached"
        );
        self.slots[slot_idx] = Some(OpenGamepadSlot {
            joystick_id: id,
            pad,
            name,
            kind,
            has_imu,
            last_buttons: 0,
            last_analog: (0, 0, 0, 0, 0, 0),
            last_imu_sent: Instant::now(),
        });
        Some((slot_idx as u8, kind))
    }

    fn on_removed(&mut self, id: JoystickId) -> Option<u8> {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|s| s.joystick_id == id) {
                info!(slot = idx, "SDL3 gamepad detached");
                *slot = None;
                return Some(idx as u8);
            }
        }
        None
    }

    fn attach_all_to_session(&self, sess: &ActiveClientSession) {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(s) = slot {
                sess.attach_gamepad(idx as u8, s.kind);
            }
        }
    }

    fn connected_infos(&self) -> Vec<ConnectedGamepadInfo> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.as_ref().map(|s| ConnectedGamepadInfo {
                    slot: idx as u8,
                    name: s.name.clone(),
                    kind: s.kind,
                    has_imu: s.has_imu,
                })
            })
            .collect()
    }

    fn poll_and_send(
        &mut self,
        sess: &ActiveClientSession,
        swap_ab_xy: bool,
        deadzone_pct: u8,
        start_hold_mouse_enabled: bool,
        mouse_mode_active: &mut bool,
        start_hold_since: &mut Option<Instant>,
    ) {
        let now = Instant::now();
        let dz_thresh = ((f32::from(deadzone_pct.min(40)) / 100.0) * 32767.0) as i32;
        let apply_dz = |v: i16| -> i16 { if i32::from(v).abs() < dz_thresh { 0 } else { v } };
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let Some(gp) = slot.as_mut() else {
                continue;
            };
            let s_u8 = idx as u8;

            // Optional Moonlight feature: hold Start for 700ms to toggle gamepad-mouse control!
            if start_hold_mouse_enabled && idx == 0 {
                if gp.pad.button(GpButton::Start) {
                    let since = start_hold_since.get_or_insert(now);
                    if now.duration_since(*since) >= Duration::from_millis(700) {
                        *mouse_mode_active = !*mouse_mode_active;
                        *start_hold_since = None;
                        info!(
                            active = *mouse_mode_active,
                            "Gamepad Start-hold mouse control toggled"
                        );
                    }
                } else {
                    *start_hold_since = None;
                }
            }

            if *mouse_mode_active && idx == 0 {
                let lx = apply_dz(gp.pad.axis(GpAxis::LeftX));
                let ly = apply_dz(gp.pad.axis(GpAxis::LeftY));
                let dx = (f32::from(lx) / 2200.0).round() as i16;
                let dy = (f32::from(ly) / 2200.0).round() as i16;
                if dx != 0 || dy != 0 {
                    sess.send_relative_mouse(dx, dy);
                }
                continue;
            }

            // Exact bitmask aligned with host-linux `gamepad_inputtino.rs` (with optional Nintendo A/B-X/Y swap)
            let mut mask = 0u32;
            let (b_south, b_east, b_west, b_north) = if swap_ab_xy {
                (
                    GpButton::East,
                    GpButton::South,
                    GpButton::North,
                    GpButton::West,
                )
            } else {
                (
                    GpButton::South,
                    GpButton::East,
                    GpButton::West,
                    GpButton::North,
                )
            };
            let btn_bits: &[(u32, GpButton)] = &[
                (1 << 0, b_south),
                (1 << 1, b_east),
                (1 << 2, b_west),
                (1 << 3, b_north),
                (1 << 4, GpButton::Back),
                (1 << 5, GpButton::Guide),
                (1 << 6, GpButton::Start),
                (1 << 7, GpButton::LeftStick),
                (1 << 8, GpButton::RightStick),
                (1 << 9, GpButton::LeftShoulder),
                (1 << 10, GpButton::RightShoulder),
                (1 << 11, GpButton::DPadUp),
                (1 << 12, GpButton::DPadDown),
                (1 << 13, GpButton::DPadLeft),
                (1 << 14, GpButton::DPadRight),
            ];
            for &(bit, btn) in btn_bits {
                if gp.pad.button(btn) {
                    mask |= bit;
                }
            }
            if mask != gp.last_buttons {
                gp.last_buttons = mask;
                sess.send_gamepad_buttons(s_u8, mask);
            }

            let lx = apply_dz(gp.pad.axis(GpAxis::LeftX));
            let ly = apply_dz(gp.pad.axis(GpAxis::LeftY));
            let rx = apply_dz(gp.pad.axis(GpAxis::RightX));
            let ry = apply_dz(gp.pad.axis(GpAxis::RightY));
            let lt = (gp.pad.axis(GpAxis::TriggerLeft).max(0) as u16).saturating_mul(2);
            let rt = (gp.pad.axis(GpAxis::TriggerRight).max(0) as u16).saturating_mul(2);
            let analog = (lx, ly, rx, ry, lt, rt);
            if analog != gp.last_analog {
                gp.last_analog = analog;
                sess.send_gamepad_analog(s_u8, lx, ly, rx, ry, lt, rt);
            }

            // 6-axis Gyro + Accel IMU at ~120Hz (8ms) when supported by controller
            if gp.has_imu && now.duration_since(gp.last_imu_sent) >= Duration::from_millis(8) {
                let mut g = [0.0f32; 3];
                let mut a = [0.0f32; 3];
                if gp
                    .pad
                    .sensor_get_data(SensorType::Gyroscope, &mut g)
                    .is_ok()
                    && gp
                        .pad
                        .sensor_get_data(SensorType::Accelerometer, &mut a)
                        .is_ok()
                {
                    let to_i16 = |v: f32, scale: f32| {
                        (v * scale)
                            .round()
                            .clamp(f32::from(i16::MIN), f32::from(i16::MAX))
                            as i16
                    };
                    // rad/s -> centi-deg/s (~573.0), m/s^2 -> centi-m/s^2 (100.0)
                    let gyro = [
                        to_i16(g[0], 572.9578),
                        to_i16(g[1], 572.9578),
                        to_i16(g[2], 572.9578),
                    ];
                    let accel = [
                        to_i16(a[0], 100.0),
                        to_i16(a[1], 100.0),
                        to_i16(a[2], 100.0),
                    ];
                    sess.send_gamepad_imu(s_u8, gyro, accel);
                    gp.last_imu_sent = now;
                }
            }
        }
    }

    fn apply_haptics(
        &mut self,
        slot: u8,
        low_freq: u16,
        high_freq: u16,
        left_trig: u16,
        right_trig: u16,
        duration_ms: u32,
    ) {
        if let Some(Some(gp)) = self.slots.get_mut(usize::from(slot)) {
            let _ = gp.pad.set_rumble(low_freq, high_freq, duration_ms);
            if left_trig > 0 || right_trig > 0 {
                let _ = gp
                    .pad
                    .set_rumble_triggers(left_trig, right_trig, duration_ms);
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = ClientCli::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if cli.session_ipc {
        // Guardrail #3: in `--session-ipc` mode ALL logs go strictly to stderr so stdout stays 100% pure JSON-Lines.
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    if let Some(out_dir) = &cli.dump_hud_snapshots {
        return hud_snapshot::render_hud_visual_snapshots(out_dir);
    }

    let settings_path = default_client_settings_path();
    let mut client_settings = ClientSettings::load_from_path(&settings_path).unwrap_or_default();
    if let Some(dec_cli) = &cli.decoder {
        client_settings.video.decoder_mode = parse_decoder_pref(dec_cli);
    }
    if let Some(rb_cli) = &cli.render_backend {
        client_settings.video.render_backend = parse_render_backend(rb_cli);
    }
    let mut initial_preset = parse_preset(&cli.preset);
    let (initial_codec, initial_auto_codec) = parse_codec_pref(&cli.codec);
    let initial_audio_layout = parse_audio_layout(&cli.audio_layout);
    let initial_yuv444 = cli.yuv444 || initial_preset == ScenePreset::Studio444;
    let mut hud_theme = HudTheme::parse(if cli.theme == "system" {
        &client_settings.ui.theme
    } else {
        &cli.theme
    });
    let mut hud_locale = HudLocale::parse(if cli.locale == "system" {
        &client_settings.ui.locale
    } else {
        &cli.locale
    });
    let mut hud_position = HudPosition::parse(&client_settings.ui.hud_position);
    let mut hud_opacity_percent = client_settings.ui.hud_opacity_percent.clamp(30, 100);
    let mut compact_hud_mode = OsdDisplayMode::parse_compact(&client_settings.ui.hud_default_mode);
    let mut initial_osd_mode = if client_settings.video.show_performance_stats {
        OsdDisplayMode::DetailedBar
    } else {
        compact_hud_mode
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("prismlink-client-net")
        .build()?;

    let client_identity = load_or_create_client_identity()?;
    let known_hosts_path = KnownHostStore::default_path();
    let mut known_hosts = KnownHostStore::load(&known_hosts_path);

    // Optional headless real-hardware E2E latency benchmark & Phase 7 feature verification mode
    if let Some(target_frames) = cli.benchmark_frames {
        let addr_str = cli
            .connect
            .as_deref()
            .ok_or("--benchmark-frames requires --connect <host:port>")?;
        let tcp_addr: SocketAddr = addr_str.parse()?;
        return run_headless_benchmark(
            &rt,
            &client_identity,
            tcp_addr,
            cli.udp_port,
            cli.pin,
            initial_preset,
            initial_codec,
            initial_auto_codec,
            client_settings.video.decoder_mode,
            client_settings.video.render_backend,
            initial_audio_layout,
            cli.hdr10,
            initial_yuv444,
            cli.width,
            cli.height,
            cli.fps,
            cli.bitrate_kbps,
            cli.mute_host_speakers,
            cli.camera_test_pattern,
            cli.send_file,
            cli.reconfigure_bitrate_kbps,
            target_frames,
        );
    }

    // Spawn background CJK system font loader off the critical path (zero first-frame stall!)
    let mut cjk_font_loader = BackgroundCjkFontLoader::spawn();

    // Under `--session-ipc`, perform the entire Happy Eyeballs + TLS 1.3 + PIN retry handshake
    // BEFORE creating the SDL3 window so Wayland never deadlocks waiting for a hidden swapchain,
    // and emit `handshake_accepted` immediately when ready to map the native zero-copy stream window!
    let mut ipc_bridge: Option<IpcBridge> = None;
    let mut ipc_connected_session: Option<Box<ActiveClientSession>> = None;
    let mut ipc_connected_decoder: Option<VideoDecoder> = None;
    if cli.session_ipc {
        let bridge = IpcBridge::start_stdio();
        IpcBridge::emit(&IpcEvent::Ready);

        let mut current_opts: Option<ConnectOptions> = None;
        loop {
            let cmd = bridge.recv_blocking();
            match cmd {
                IpcCommand::Connect {
                    target,
                    candidate_addrs,
                    udp_port,
                    host_id,
                    host_name: _,
                    preset,
                    pin,
                    theme,
                    locale,
                    hud_mode,
                    settings,
                } => {
                    if let Some(s) = settings {
                        client_settings = *s;
                    }
                    initial_preset = parse_preset(&preset);
                    hud_theme = HudTheme::parse(&theme);
                    hud_locale = HudLocale::parse(&locale);
                    hud_position = HudPosition::parse(&client_settings.ui.hud_position);
                    hud_opacity_percent = client_settings.ui.hud_opacity_percent.clamp(30, 100);
                    compact_hud_mode = OsdDisplayMode::parse_compact(if hud_mode.is_empty() {
                        &client_settings.ui.hud_default_mode
                    } else {
                        &hud_mode
                    });
                    initial_osd_mode = if client_settings.video.show_performance_stats {
                        OsdDisplayMode::DetailedBar
                    } else {
                        compact_hud_mode
                    };
                    let want_444 = client_settings.video.chroma == ChromaPreference::Yuv444
                        || initial_preset == ScenePreset::Studio444;
                    let res_w = client_settings.video.width.clamp(640, 7680);
                    let res_h = client_settings.video.height.clamp(480, 4320);
                    let target_fps = client_settings.video.fps.clamp(15, 360);
                    let (pref_codec, auto_codec) = match client_settings.video.codec {
                        CodecPreference::Auto => (VideoCodec::Hevc, true),
                        CodecPreference::H264 => (VideoCodec::H264, false),
                        CodecPreference::Hevc => (VideoCodec::Hevc, false),
                        CodecPreference::Av1 => (VideoCodec::Av1, false),
                    };
                    let pref_audio_layout =
                        parse_audio_layout(&client_settings.audio.channel_layout);

                    let mut candidates = Vec::new();
                    if let Ok(primary_tcp) = target.parse::<SocketAddr>() {
                        let src = if prismlink_net::prober::is_tailscale_cgnat_ip(primary_tcp.ip())
                        {
                            prismlink_net::EndpointSource::Tailscale
                        } else {
                            prismlink_net::EndpointSource::StaticManual
                        };
                        candidates.push(prismlink_net::CandidateEndpoint {
                            source: src,
                            tcp_addr: primary_tcp,
                            udp_addr: SocketAddr::new(primary_tcp.ip(), udp_port),
                            tailscale_derp_region: None,
                        });
                    }
                    for raw in candidate_addrs {
                        if let Ok(ip) = raw.parse::<std::net::IpAddr>() {
                            let port = candidates
                                .first()
                                .map(|c| c.tcp_addr.port())
                                .unwrap_or(prismlink_net::DEFAULT_TCP_PORT);
                            let tcp = SocketAddr::new(ip, port);
                            if !candidates.iter().any(|c| c.tcp_addr == tcp) {
                                let src = if prismlink_net::prober::is_tailscale_cgnat_ip(ip) {
                                    prismlink_net::EndpointSource::Tailscale
                                } else {
                                    prismlink_net::EndpointSource::StaticManual
                                };
                                candidates.push(prismlink_net::CandidateEndpoint {
                                    source: src,
                                    tcp_addr: tcp,
                                    udp_addr: SocketAddr::new(ip, udp_port),
                                    tailscale_derp_region: None,
                                });
                            }
                        }
                    }
                    if candidates.is_empty() {
                        IpcBridge::emit(&IpcEvent::Error {
                            code: "invalid_target".into(),
                            message: format!("Invalid target address '{target}'"),
                        });
                        continue;
                    }

                    let parsed_hid = host_id
                        .as_deref()
                        .and_then(|s| prismlink_protocol::parse_compact_or_full_node_id(s).ok());
                    let mut opts = ConnectOptions {
                        client_name: "PrismLink-Desktop".into(),
                        candidates,
                        expected_host_id: parsed_hid,
                        pairing_pin: pin,
                        preset: initial_preset,
                        preferred_codec: pref_codec,
                        prefer_auto_codec: auto_codec,
                        preferred_audio_layout: pref_audio_layout,
                        prefer_hdr10: client_settings.video.hdr10 || cli.hdr10,
                        prefer_yuv444: want_444,
                        target_width: res_w,
                        target_height: res_h,
                        target_fps,
                        bitrate_kbps: Some(client_settings.video.bitrate_kbps),
                        mute_host_speakers: client_settings.audio.mute_host_speakers,
                        abr_enabled: client_settings.video.abr_enabled,
                        enable_camera_uplink: client_settings.camera.enabled,
                        app_id: "desktop".into(),
                        quit_app_on_disconnect: client_settings.session.quit_app_on_disconnect,
                        clipboard_enabled: client_settings.clipboard.enabled,
                        clipboard_direction: client_settings.clipboard.direction,
                        file_save_dir: PathBuf::from(
                            &client_settings.file_transfer.default_save_dir,
                        ),
                        file_max_mb: client_settings.file_transfer.max_file_mb,
                        file_rate_limit_mbps: client_settings.file_transfer.rate_limit_mbps,
                    };
                    IpcBridge::emit(&IpcEvent::Connecting {
                        target: target.clone(),
                    });
                    match rt.block_on(connect_to_host(&client_identity, opts.clone())) {
                        Ok(ConnectOutcome::Connected(sess)) => {
                            sess.apply_audio_dsp_config(settings_to_dsp_config(&client_settings));
                            let video_cfg = sess.active_video_config.read().unwrap().clone();
                            let dec = VideoDecoder::new(
                                video_cfg.codec,
                                client_settings.video.decoder_mode,
                            )?;
                            let (link_profile, rtt_ms, derp_region) = {
                                let tel = sess.telemetry.read().unwrap();
                                (
                                    format!("{:?}", tel.link_kind),
                                    tel.waterfall.network_rtt_ms,
                                    tel.derp_region.clone(),
                                )
                            };
                            let resolved_udp = opts
                                .candidates
                                .first()
                                .map(|c| c.udp_addr.port())
                                .unwrap_or(udp_port);
                            known_hosts.upsert_connected(
                                sess.host_id,
                                &sess.host_name,
                                "prismlink",
                                sess.host_tcp_addr,
                                resolved_udp,
                                initial_preset,
                            );
                            let _ = known_hosts.save(&known_hosts_path);
                            IpcBridge::emit(&IpcEvent::HandshakeAccepted {
                                host_name: sess.host_name.clone(),
                                link_profile,
                                rtt_ms,
                                derp_region,
                            });
                            ipc_connected_session = Some(sess);
                            ipc_connected_decoder = Some(dec);
                            break;
                        }
                        Ok(ConnectOutcome::PinRequired {
                            host_name,
                            host_fingerprint,
                            ..
                        }) => {
                            opts.pairing_pin = None;
                            current_opts = Some(opts);
                            IpcBridge::emit(&IpcEvent::PinRequired {
                                host_name,
                                fingerprint: host_fingerprint,
                            });
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            let lower = msg.to_ascii_lowercase();
                            if lower.contains("pin") || lower.contains("401") {
                                opts.pairing_pin = None;
                                current_opts = Some(opts);
                                IpcBridge::emit(&IpcEvent::PinRejected {
                                    reason: msg,
                                    retry_after_secs: if lower.contains("429") {
                                        Some(60)
                                    } else {
                                        None
                                    },
                                });
                            } else {
                                IpcBridge::emit(&IpcEvent::Error {
                                    code: "connect_failed".into(),
                                    message: msg,
                                });
                            }
                        }
                    }
                }
                IpcCommand::SubmitPin { pin } => {
                    if let Some(mut opts) = current_opts.clone() {
                        opts.pairing_pin = Some(pin);
                        match rt.block_on(connect_to_host(&client_identity, opts.clone())) {
                            Ok(ConnectOutcome::Connected(sess)) => {
                                sess.apply_audio_dsp_config(settings_to_dsp_config(
                                    &client_settings,
                                ));
                                let video_cfg = sess.active_video_config.read().unwrap().clone();
                                let dec = VideoDecoder::new(
                                    video_cfg.codec,
                                    client_settings.video.decoder_mode,
                                )?;
                                let (link_profile, rtt_ms, derp_region) = {
                                    let tel = sess.telemetry.read().unwrap();
                                    (
                                        format!("{:?}", tel.link_kind),
                                        tel.waterfall.network_rtt_ms,
                                        tel.derp_region.clone(),
                                    )
                                };
                                let resolved_udp = opts
                                    .candidates
                                    .first()
                                    .map(|c| c.udp_addr.port())
                                    .unwrap_or(DEFAULT_UDP_PORT);
                                known_hosts.upsert_connected(
                                    sess.host_id,
                                    &sess.host_name,
                                    "prismlink",
                                    sess.host_tcp_addr,
                                    resolved_udp,
                                    initial_preset,
                                );
                                let _ = known_hosts.save(&known_hosts_path);
                                IpcBridge::emit(&IpcEvent::HandshakeAccepted {
                                    host_name: sess.host_name.clone(),
                                    link_profile,
                                    rtt_ms,
                                    derp_region,
                                });
                                ipc_connected_session = Some(sess);
                                ipc_connected_decoder = Some(dec);
                                break;
                            }
                            Ok(ConnectOutcome::PinRequired {
                                host_name,
                                host_fingerprint,
                                ..
                            }) => {
                                IpcBridge::emit(&IpcEvent::PinRequired {
                                    host_name,
                                    fingerprint: host_fingerprint,
                                });
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                let lower = msg.to_ascii_lowercase();
                                IpcBridge::emit(&IpcEvent::PinRejected {
                                    reason: msg,
                                    retry_after_secs: if lower.contains("429") {
                                        Some(60)
                                    } else {
                                        None
                                    },
                                });
                            }
                        }
                    }
                }
                IpcCommand::Cancel | IpcCommand::Disconnect | IpcCommand::StdinEof => {
                    IpcBridge::emit(&IpcEvent::Disconnected {
                        reason: "cancelled".into(),
                    });
                    return Ok(());
                }
                IpcCommand::SendFile { .. }
                | IpcCommand::CancelFile { .. }
                | IpcCommand::ToggleCamera { .. } => {}
            }
        }
        ipc_bridge = Some(bridge);
    }

    // Set SDL3 app metadata BEFORE sdl3::init() so Wayland `app_id` strictly matches
    // `org.prismlink.Client.desktop` (case-sensitive under KDE Plasma 6 KWin!).
    let _ = sdl3::set_app_metadata(
        Some("PrismLink"),
        Some(env!("CARGO_PKG_VERSION")),
        Some("org.prismlink.Client"),
    );

    // Initialize SDL3 (Video + Multi-Channel Audio + Mic + Multi-Gamepad) + zero-queue wgpu/Vulkan + egui
    let sdl = sdl3::init()?;
    let video = sdl.video()?;
    if client_settings.session.keep_awake {
        let _ = video.disable_screen_saver();
    }
    let mut audio_player = sdl.audio().ok().map(|a| {
        let mut p = SdlAudioPlayer::new(a);
        p.volume = (client_settings.audio.output_volume_percent as f32 / 100.0).clamp(0.0, 2.0);
        p
    });
    let mut mic_recorder = sdl.audio().ok().map(SdlMicRecorder::new);
    let mut gamepad_mgr = sdl.gamepad().ok().map(SdlGamepadManager::new);
    let mut clipboard_bridge = ClientClipboardBridge::new();
    clipboard_bridge.enabled = client_settings.clipboard.enabled;

    let hotkey_matcher = HotkeyMatcher::new(client_settings.hotkeys.clone());
    let mut camera_pumper = CameraUplinkPumper::new();
    let mut vad_detector =
        VoiceActivityDetector::new(client_settings.audio.vad_threshold_db as f32);
    let mut mic_rms_dbfs: f32 = -80.0;
    let mut view_only = client_settings.session.view_only;
    let mut host_speakers_muted = client_settings.audio.mute_host_speakers;
    let mut window_focused = true;
    let mut is_fullscreen = matches!(
        client_settings.video.display_mode,
        DisplayWindowMode::Borderless | DisplayWindowMode::Fullscreen
    );
    let mut gamepad_mouse_mode = false;
    let mut gamepad_start_hold_since: Option<Instant> = None;
    let mut active_file_transfers: Vec<FileTransferUiItem> = Vec::new();
    let mut file_path_input = String::new();
    let mut pending_power_confirm: Option<RemotePowerAction> = None;
    let mut power_status: Option<String> = None;

    // Optional local ASR engine via safe `PRISMLINK_ASR_CMD` template (no shell injection)
    let asr_engine: Option<Arc<SubprocessLocalAsrEngine>> =
        match SubprocessLocalAsrEngine::from_env() {
            Some(Ok(engine)) => {
                info!(engine = %engine.engine_name(), "Local ASR voice typing engine ready");
                Some(Arc::new(engine))
            }
            Some(Err(e)) => {
                warn!(error = %e, "Invalid PRISMLINK_ASR_CMD; local mic ASR disabled");
                None
            }
            None => None,
        };
    let (asr_result_tx, asr_result_rx) = mpsc::channel::<Result<String, String>>();
    let mut voice_segmenter = VoiceSegmenter::new();
    let mut mic_pcm_scratch: Vec<f32> = Vec::with_capacity(4096);
    let mut voice_mode = match client_settings.audio.input_mode {
        MicInputMode::Muted => VoiceInputMode::Muted,
        MicInputMode::PushToTalk => VoiceInputMode::PushToTalk,
        MicInputMode::Vad => VoiceInputMode::Vad,
        MicInputMode::Open => VoiceInputMode::OpenMic,
    };
    let mut ptt_held = false;
    let mut voice_typing = VoiceTypingState {
        asr_available: asr_engine.is_some(),
        ..VoiceTypingState::default()
    };
    let mut active_virtual_display_id: Option<u32> = None;

    let mut win_builder = video.window("PrismLink", 1280, 800);
    win_builder.resizable().high_pixel_density();
    if is_fullscreen {
        win_builder.fullscreen();
    }
    let mut window = win_builder.build()?;
    set_sdl_window_icon(&mut window);

    let (init_w, init_h) = window.size_in_pixels();
    let create_gl_renderer =
        |win: &sdl3::video::Window, w: u32, h: u32| -> Result<WgpuVideoRenderer, String> {
            let gl_instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::GL,
                ..Default::default()
            });
            let gl_surface = unsafe {
                gl_instance
                    .create_surface_unsafe(
                        wgpu::SurfaceTargetUnsafe::from_window(win)
                            .map_err(|e| format!("wgpu GL window handle failed: {e}"))?,
                    )
                    .map_err(|e| format!("wgpu GL create_surface failed: {e}"))?
            };
            WgpuVideoRenderer::new(gl_surface, &gl_instance, w, h)
        };
    let mut renderer = match client_settings.video.render_backend {
        RenderBackendPreference::Compatibility => {
            info!(
                "Render backend configured to Compatibility (OpenGL/EGL); bypassing Vulkan DMA-BUF"
            );
            create_gl_renderer(&window, init_w, init_h)?
        }
        RenderBackendPreference::Vulkan => {
            let vk_instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..Default::default()
            });
            let vk_surface = unsafe {
                vk_instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::from_window(&window)?)
                    .map_err(|e| format!("wgpu Vulkan create_surface failed: {e}"))?
            };
            match WgpuVideoRenderer::new(vk_surface, &vk_instance, init_w, init_h) {
                Ok(r) => r,
                Err(vk_err) => {
                    warn!(
                        error = %vk_err,
                        "Explicit Vulkan renderer unavailable; safely falling back to OpenGL/EGL Compatibility mode"
                    );
                    create_gl_renderer(&window, init_w, init_h)?
                }
            }
        }
        RenderBackendPreference::Auto => {
            let primary_instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12,
                ..Default::default()
            });
            // Safety: `window` outlives `renderer` because `renderer` is dropped before `window` at end of main.
            let primary_surface = unsafe {
                primary_instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::from_window(&window)?)
                    .map_err(|e| format!("wgpu create_surface failed: {e}"))?
            };
            match WgpuVideoRenderer::new(primary_surface, &primary_instance, init_w, init_h) {
                Ok(r) => r,
                Err(primary_err) => {
                    warn!(
                        error = %primary_err,
                        "Primary Vulkan/Metal/DX12 renderer unavailable; falling back to OpenGL/EGL"
                    );
                    create_gl_renderer(&window, init_w, init_h)?
                }
            }
        }
    };
    renderer.set_present_config(
        client_settings.video.vsync,
        client_settings.video.frame_pacing,
    );
    renderer.set_scale_mode(client_settings.video.scale_mode);
    info!(present_mode = ?renderer.present_mode(), "Swapchain ready");
    let egui_ctx = egui::Context::default();
    apply_hud_theme_style(&egui_ctx, hud_theme);
    let mut hud_drawer_tab = HudDrawerTab::QuickControls;
    let mut ipc_stream_started_emitted = false;

    let mut dashboard = DashboardState {
        selected_preset: initial_preset,
        selected_codec: initial_codec,
        selected_audio_layout: initial_audio_layout,
        prefer_hdr10: cli.hdr10,
        prefer_yuv444: initial_yuv444,
        ..DashboardState::default()
    };
    if let Some(addr) = &cli.connect {
        dashboard.direct_addr = addr.clone();
        dashboard.direct_udp_port = cli.udp_port;
    } else if !cli.session_ipc {
        // Initial LAN mDNS + Tailscale LocalAPI + Saved KnownHosts discovery
        dashboard.host_cards = rt.block_on(discover_unified_hosts(
            &known_hosts,
            Duration::from_millis(450),
        ));
    }

    let mut active_session: Option<Box<ActiveClientSession>> = ipc_connected_session;
    let mut active_decoder: Option<VideoDecoder> = ipc_connected_decoder;
    let mut active_preset = initial_preset;
    let mut osd_mode = initial_osd_mode;
    let mut show_health_drawer = false;
    let mut mouse_captured = false;
    let mut pending_connect_opts: Option<ConnectOptions> = None;

    if let Some(sess) = &active_session {
        if let Some(mgr) = gamepad_mgr.as_ref() {
            mgr.attach_all_to_session(sess);
        }
        if client_settings.input.gamepad_force_slot1
            && gamepad_mgr
                .as_ref()
                .is_none_or(|m| m.connected_infos().is_empty())
        {
            sess.attach_gamepad(0, GamepadKind::Xbox360);
        }
        if client_settings.camera.enabled || cli.camera_test_pattern {
            camera_pumper.start(
                sess,
                &client_settings.camera.device,
                client_settings.camera.width,
                client_settings.camera.height,
                client_settings.camera.fps,
            );
        }
        let abs_mode = client_settings.input.mouse_mode == MouseMode::AbsoluteDesktop;
        mouse_captured = !view_only && !abs_mode;
        sdl.mouse().set_relative_mouse_mode(&window, mouse_captured);
    }

    // CLI `--connect` bypasses Dashboard straight into streaming
    if let Some(addr_str) = &cli.connect {
        match addr_str.parse::<SocketAddr>() {
            Ok(tcp_addr) => {
                let mut opts = ConnectOptions::direct_lan(tcp_addr, cli.udp_port, initial_preset);
                opts.preferred_codec = initial_codec;
                opts.prefer_auto_codec = initial_auto_codec;
                opts.preferred_audio_layout = initial_audio_layout;
                opts.prefer_hdr10 = cli.hdr10;
                opts.prefer_yuv444 = initial_yuv444;
                opts.target_width = cli.width;
                opts.target_height = cli.height;
                opts.target_fps = cli.fps;
                opts.bitrate_kbps = cli.bitrate_kbps;
                opts.mute_host_speakers =
                    cli.mute_host_speakers || client_settings.audio.mute_host_speakers;
                opts.pairing_pin = cli.pin.clone();
                try_start_session(
                    &rt,
                    &client_identity,
                    opts,
                    client_settings.video.decoder_mode,
                    &mut dashboard,
                    &mut known_hosts,
                    &known_hosts_path,
                    &mut active_session,
                    &mut active_decoder,
                    &mut pending_connect_opts,
                    &mut active_preset,
                    gamepad_mgr.as_ref(),
                );
                if let Some(sess) = &active_session {
                    sess.apply_audio_dsp_config(settings_to_dsp_config(&client_settings));
                    if cli.camera_test_pattern || client_settings.camera.enabled {
                        camera_pumper.start(
                            sess,
                            &client_settings.camera.device,
                            client_settings.camera.width,
                            client_settings.camera.height,
                            client_settings.camera.fps,
                        );
                    }
                    mouse_captured = !view_only
                        && client_settings.input.mouse_mode != MouseMode::AbsoluteDesktop;
                    sdl.mouse().set_relative_mouse_mode(&window, mouse_captured);
                }
            }
            Err(e) => {
                dashboard.status_banner = Some(format!("Invalid --connect address: {e}"));
            }
        }
    }

    let mut event_pump = sdl.event_pump()?;
    let mut egui_events: Vec<egui::Event> = Vec::with_capacity(64);
    let mut egui_modifiers = egui::Modifiers::default();
    let mut cursor_pos = egui::pos2(0.0, 0.0);
    let start_epoch = Instant::now();

    'main_loop: loop {
        egui_events.clear();
        let (frame_win_w, frame_win_h) = window.size();
        let (frame_pix_w, frame_pix_h) = window.size_in_pixels();
        let (frame_ppp, frame_rect_w, frame_rect_h, egui_scale_x, egui_scale_y) =
            compute_egui_hidpi_geometry(frame_win_w, frame_win_h, frame_pix_w, frame_pix_h);

        // Enforce strict input mutual exclusion:
        // Control Center, PIN modal, Voice Typing dialog, or View-Only => release SDL3 relative mouse & NEVER forward to Host!
        let ui_blocks_host_input = active_session.is_none()
            || view_only
            || dashboard.pin_prompt.is_some()
            || voice_typing.open
            || osd_mode == OsdDisplayMode::ExpandedControlCenter;
        let abs_mouse_mode = client_settings.input.mouse_mode == MouseMode::AbsoluteDesktop;
        let can_send_host_input = !ui_blocks_host_input && (mouse_captured || abs_mouse_mode);
        // When in unlocked AbsoluteDesktop ("Sharp Office") mode, allow clicking the compact HUD pill/bar/dot
        // without forwarding those clicks to the remote desktop.
        let pointer_over_hud = !mouse_captured
            && !ui_blocks_host_input
            && osd_mode != OsdDisplayMode::Hidden
            && egui_ctx.is_pointer_over_area();

        if ui_blocks_host_input && mouse_captured {
            mouse_captured = false;
            sdl.mouse().set_relative_mouse_mode(&window, false);
        }

        for event in event_pump.poll_iter() {
            match event {
                Event::Quit { .. } => break 'main_loop,
                Event::Window {
                    win_event: WindowEvent::PixelSizeChanged(w, h) | WindowEvent::Resized(w, h),
                    ..
                } => {
                    let (pw, ph) = window.size_in_pixels();
                    renderer.resize(pw.max(w as u32), ph.max(h as u32));
                }
                Event::Window {
                    win_event: WindowEvent::FocusLost,
                    ..
                } => {
                    window_focused = false;
                }
                Event::Window {
                    win_event: WindowEvent::FocusGained,
                    ..
                } => {
                    window_focused = true;
                }
                Event::GamepadAdded { which, .. } => {
                    if let Some(mgr) = &mut gamepad_mgr
                        && let Some((slot, kind)) = mgr.on_added(which)
                        && let Some(sess) = &active_session
                    {
                        sess.attach_gamepad(slot, kind);
                    }
                }
                Event::GamepadRemoved { which, .. } => {
                    if let Some(mgr) = &mut gamepad_mgr
                        && let Some(slot) = mgr.on_removed(which)
                        && let Some(sess) = &active_session
                    {
                        sess.detach_gamepad(slot);
                    }
                }
                Event::KeyDown {
                    keycode,
                    scancode,
                    keymod,
                    repeat,
                    ..
                } => {
                    egui_modifiers = sdl_mod_to_egui(keymod);
                    if hotkey_matcher.is_ptt_key(keycode) {
                        ptt_held = true;
                    }

                    // Dynamic user-customizable hotkeys (supports zero-conflict Moonlight coexistence!)
                    if !repeat
                        && active_session.is_some()
                        && let Some(hk) = hotkey_matcher.match_action(keycode, keymod)
                    {
                        match hk {
                            HotkeyAction::ToggleHud => {
                                osd_mode = if osd_mode == OsdDisplayMode::ExpandedControlCenter {
                                    match compact_hud_mode {
                                        OsdDisplayMode::Hidden => OsdDisplayMode::Hidden,
                                        other => other,
                                    }
                                } else {
                                    OsdDisplayMode::ExpandedControlCenter
                                };
                            }
                            HotkeyAction::VoiceTyping => {
                                voice_typing.open = !voice_typing.open;
                                if !voice_typing.open {
                                    voice_typing.recording = false;
                                }
                            }
                            HotkeyAction::ToggleMouseLock => {
                                if osd_mode != OsdDisplayMode::ExpandedControlCenter
                                    && !voice_typing.open
                                    && !view_only
                                {
                                    mouse_captured = !mouse_captured;
                                    sdl.mouse().set_relative_mouse_mode(&window, mouse_captured);
                                }
                            }
                            HotkeyAction::ToggleFullscreen => {
                                is_fullscreen = !is_fullscreen;
                                let _ = window.set_fullscreen(is_fullscreen);
                            }
                            HotkeyAction::ToggleMicMute => {
                                voice_mode = if voice_mode == VoiceInputMode::Muted {
                                    VoiceInputMode::OpenMic
                                } else {
                                    VoiceInputMode::Muted
                                };
                            }
                            HotkeyAction::SwitchDisplay => {
                                if let Some(sess) = &active_session {
                                    let cur = sess.active_video_config.read().unwrap().display_id;
                                    sess.switch_display(cur.wrapping_add(1) % 2);
                                }
                            }
                            HotkeyAction::ForceIdr => {
                                if let Some(sess) = &active_session {
                                    sess.request_idr("user-hotkey-force-idr");
                                }
                            }
                            HotkeyAction::ToggleShortcutPassthrough => {
                                view_only = !view_only;
                                if view_only && mouse_captured {
                                    mouse_captured = false;
                                    sdl.mouse().set_relative_mouse_mode(&window, false);
                                }
                            }
                            HotkeyAction::Disconnect => {
                                camera_pumper.stop(active_session.as_deref());
                                disconnect_session(
                                    &mut active_session,
                                    &mut active_decoder,
                                    &mut renderer,
                                    audio_player.as_mut(),
                                    mic_recorder.as_mut(),
                                    &mut clipboard_bridge,
                                    &mut voice_typing,
                                    &mut active_virtual_display_id,
                                    &sdl,
                                    &window,
                                    &mut mouse_captured,
                                );
                            }
                        }
                        continue;
                    }

                    if can_send_host_input {
                        if let (Some(sess), Some(sc)) = (&active_session, scancode) {
                            sess.send_discrete(DiscreteEventKind::Key {
                                hid_usage: remap_scancode_for_input_settings(sc, &client_settings),
                                pressed: true,
                            });
                        }
                    } else if let Some(ekey) = sdl_key_to_egui(keycode) {
                        egui_events.push(egui::Event::Key {
                            key: ekey,
                            physical_key: None,
                            pressed: true,
                            repeat,
                            modifiers: egui_modifiers,
                        });
                    }
                }
                Event::KeyUp {
                    keycode,
                    scancode,
                    keymod,
                    ..
                } => {
                    egui_modifiers = sdl_mod_to_egui(keymod);
                    if hotkey_matcher.is_ptt_key(keycode) {
                        ptt_held = false;
                    }
                    if can_send_host_input {
                        if let (Some(sess), Some(sc)) = (&active_session, scancode) {
                            sess.send_discrete(DiscreteEventKind::Key {
                                hid_usage: remap_scancode_for_input_settings(sc, &client_settings),
                                pressed: false,
                            });
                        }
                    } else if let Some(ekey) = sdl_key_to_egui(keycode) {
                        egui_events.push(egui::Event::Key {
                            key: ekey,
                            physical_key: None,
                            pressed: false,
                            repeat: false,
                            modifiers: egui_modifiers,
                        });
                    }
                }
                Event::TextInput { text, .. } => {
                    if ui_blocks_host_input {
                        egui_events.push(egui::Event::Text(text));
                    }
                }
                Event::MouseMotion {
                    x, y, xrel, yrel, ..
                } => {
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                        egui_events.push(egui::Event::PointerMoved(cursor_pos));
                    }
                    if can_send_host_input
                        && !pointer_over_hud
                        && let Some(sess) = &active_session
                    {
                        if abs_mouse_mode {
                            let (ww, wh) = window.size();
                            let (nx, ny) = renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                            sess.send_absolute_mouse(nx, ny, 0);
                        } else {
                            let dx =
                                xrel.round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
                            let dy =
                                yrel.round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
                            if dx != 0 || dy != 0 {
                                sess.send_relative_mouse(dx, dy);
                            }
                        }
                    }
                }
                Event::MouseButtonDown {
                    x, y, mouse_btn, ..
                } => {
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                    }
                    if can_send_host_input && !pointer_over_hud {
                        if let (Some(sess), Some(btn)) = (
                            &active_session,
                            sdl_button_to_wire(mouse_btn, client_settings.input.swap_mouse_buttons),
                        ) {
                            if abs_mouse_mode {
                                let (ww, wh) = window.size();
                                let (nx, ny) =
                                    renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                                sess.send_absolute_mouse(nx, ny, 0);
                            }
                            sess.send_discrete(DiscreteEventKind::MouseButton {
                                button: btn,
                                pressed: true,
                            });
                        }
                    } else if active_session.is_some()
                        && !ui_blocks_host_input
                        && !mouse_captured
                        && !abs_mouse_mode
                        && !pointer_over_hud
                        && mouse_btn == SdlMouseButton::Left
                    {
                        mouse_captured = true;
                        sdl.mouse().set_relative_mouse_mode(&window, true);
                    } else if let Some(ebtn) = sdl_btn_to_egui(mouse_btn) {
                        egui_events.push(egui::Event::PointerButton {
                            pos: cursor_pos,
                            button: ebtn,
                            pressed: true,
                            modifiers: egui_modifiers,
                        });
                    }
                }
                Event::MouseButtonUp {
                    x, y, mouse_btn, ..
                } => {
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                    }
                    if can_send_host_input && !pointer_over_hud {
                        if let (Some(sess), Some(btn)) = (
                            &active_session,
                            sdl_button_to_wire(mouse_btn, client_settings.input.swap_mouse_buttons),
                        ) {
                            sess.send_discrete(DiscreteEventKind::MouseButton {
                                button: btn,
                                pressed: false,
                            });
                        }
                    } else if let Some(ebtn) = sdl_btn_to_egui(mouse_btn) {
                        egui_events.push(egui::Event::PointerButton {
                            pos: cursor_pos,
                            button: ebtn,
                            pressed: false,
                            modifiers: egui_modifiers,
                        });
                    }
                }
                Event::MouseWheel { x, y, .. } => {
                    if can_send_host_input && !pointer_over_hud {
                        if let Some(sess) = &active_session {
                            let dir = if client_settings.input.reverse_scroll {
                                -1.0
                            } else {
                                1.0
                            };
                            sess.send_scroll((x * dir).round() as i16, (y * dir).round() as i16);
                        }
                    } else {
                        egui_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(x, y),
                            modifiers: egui_modifiers,
                        });
                    }
                }
                _ => {}
            }
        }

        // Poll attached SDL3 gamepads (buttons, sticks, triggers, 6-axis IMU) & apply downlink haptics
        if let Some(sess) = &active_session {
            if let Some(mgr) = &mut gamepad_mgr {
                let allow_gp = !ui_blocks_host_input
                    && (window_focused || client_settings.input.gamepad_background_input);
                if allow_gp {
                    mgr.poll_and_send(
                        sess,
                        client_settings.input.gamepad_swap_ab_xy,
                        client_settings.input.gamepad_deadzone_percent.min(40) as u8,
                        client_settings.input.gamepad_start_mouse_mode,
                        &mut gamepad_mouse_mode,
                        &mut gamepad_start_hold_since,
                    );
                }
                while let Ok(hap) = sess.haptics_rx.try_recv() {
                    if client_settings.input.gamepad_rumble {
                        mgr.apply_haptics(
                            hap.slot,
                            hap.low_freq_motor,
                            hap.high_freq_motor,
                            hap.left_trigger_motor,
                            hap.right_trigger_motor,
                            250,
                        );
                    }
                }
            }

            // Drain decoded Opus multi-channel PCM into SDL3 AudioStream (honoring mute_when_unfocused!)
            if let Some(player) = &mut audio_player {
                let prev_muted = player.muted;
                if client_settings.audio.mute_when_unfocused && !window_focused {
                    player.muted = true;
                }
                let mut last_buf_ms = None;
                while let Ok(pcm) = sess.audio_rx.try_recv() {
                    last_buf_ms = Some(player.push_pcm(pcm.channels, &pcm.samples));
                }
                player.muted = prev_muted;
                if let Some(buf_ms) = last_buf_ms {
                    sess.telemetry.write().unwrap().waterfall.audio_buffer_ms = buf_ms;
                    sess.set_aec_delay_ms(buf_ms.round() as i32);
                }
            }

            // Full-duplex virtual mic capture (Gain + RMS + VAD + WebRTC AEC3/NS/AGC/HPF + Opus uplink)
            let mic_gain =
                (client_settings.audio.input_gain_percent as f32 / 100.0).clamp(0.0, 2.0);
            let need_mic_hw = voice_typing.recording
                || match voice_mode {
                    VoiceInputMode::Muted => false,
                    VoiceInputMode::PushToTalk => ptt_held,
                    VoiceInputMode::Vad | VoiceInputMode::OpenMic => true,
                };
            if let Some(mic) = &mut mic_recorder {
                if need_mic_hw {
                    if mic.ensure_started() {
                        mic.drain_mono_48k(&mut mic_pcm_scratch);
                        if !mic_pcm_scratch.is_empty() {
                            if (mic_gain - 1.0).abs() > 0.01 {
                                apply_soft_clip_gain(&mut mic_pcm_scratch, mic_gain);
                            }
                            mic_rms_dbfs = compute_rms_dbfs(&mic_pcm_scratch);
                            if voice_typing.recording {
                                if let Some(utt_16k) = voice_segmenter.push_48k(&mic_pcm_scratch)
                                    && let Some(engine) = &asr_engine
                                {
                                    let eng = Arc::clone(engine);
                                    let tx = asr_result_tx.clone();
                                    voice_typing.status =
                                        Some("Transcribing utterance locally...".to_owned());
                                    std::thread::spawn(move || {
                                        let _ = tx.send(eng.transcribe_16k_mono(&utt_16k));
                                    });
                                }
                            } else {
                                let should_send = match voice_mode {
                                    VoiceInputMode::Muted => false,
                                    VoiceInputMode::PushToTalk => ptt_held,
                                    VoiceInputMode::Vad => vad_detector.evaluate(&mic_pcm_scratch),
                                    VoiceInputMode::OpenMic => true,
                                };
                                if should_send {
                                    sess.push_mic_pcm_48k_mono(&mic_pcm_scratch);
                                }
                            }
                        }
                    }
                } else {
                    mic.pause_and_clear();
                    mic_rms_dbfs = -80.0;
                }
            }

            // Camera uplink synthetic / local pumper
            camera_pumper.tick(sess);

            // Drain bidirectional file transfer events for OSD & Launcher IPC
            while let Ok(fev) = sess.file_event_rx.try_recv() {
                match fev {
                    ClientFileTransferEvent::Started {
                        transfer_id,
                        direction,
                        filename,
                        total_bytes,
                    } => {
                        active_file_transfers.insert(
                            0,
                            FileTransferUiItem {
                                transfer_id,
                                direction,
                                filename,
                                transferred_bytes: 0,
                                total_bytes,
                                status: "Transferring...".into(),
                                completed: false,
                                failed: false,
                            },
                        );
                        active_file_transfers.truncate(12);
                    }
                    ClientFileTransferEvent::Progress {
                        transfer_id,
                        direction,
                        filename,
                        transferred_bytes,
                        total_bytes,
                    } => {
                        if let Some(it) = active_file_transfers
                            .iter_mut()
                            .find(|i| i.transfer_id == transfer_id)
                        {
                            it.transferred_bytes = transferred_bytes;
                            it.total_bytes = total_bytes;
                        }
                        if ipc_bridge.is_some() {
                            IpcBridge::emit(&IpcEvent::FileProgress {
                                transfer_id,
                                direction,
                                filename,
                                transferred_bytes,
                                total_bytes,
                            });
                        }
                    }
                    ClientFileTransferEvent::Completed {
                        transfer_id,
                        direction,
                        filename,
                        saved_path,
                        sha256_hex,
                    } => {
                        if let Some(it) = active_file_transfers
                            .iter_mut()
                            .find(|i| i.transfer_id == transfer_id)
                        {
                            it.transferred_bytes = it.total_bytes;
                            it.status = "SHA-256 OK".into();
                            it.completed = true;
                        }
                        if ipc_bridge.is_some() {
                            IpcBridge::emit(&IpcEvent::FileCompleted {
                                transfer_id,
                                direction,
                                filename,
                                saved_path,
                                sha256_hex,
                            });
                        }
                    }
                    ClientFileTransferEvent::Failed {
                        transfer_id,
                        direction,
                        filename,
                        reason,
                    } => {
                        if let Some(it) = active_file_transfers
                            .iter_mut()
                            .find(|i| i.transfer_id == transfer_id)
                        {
                            it.status = reason.clone();
                            it.failed = true;
                        }
                        if ipc_bridge.is_some() {
                            IpcBridge::emit(&IpcEvent::FileFailed {
                                transfer_id,
                                direction,
                                filename,
                                reason,
                            });
                        }
                    }
                }
            }

            // Drain remote power execution results
            while let Ok(pres) = sess.power_result_rx.try_recv() {
                power_status = Some(pres.detail.clone());
                if ipc_bridge.is_some() {
                    IpcBridge::emit(&IpcEvent::PowerResult {
                        accepted: pres.accepted,
                        detail: pres.detail,
                    });
                }
            }

            // Drain completed background local ASR transcriptions and inject into Host focus
            while let Ok(res) = asr_result_rx.try_recv() {
                match res {
                    Ok(text) if !text.is_empty() => {
                        sess.send_asr_text(text.clone(), true);
                        voice_typing.status = Some(format!("Injected: \"{text}\""));
                    }
                    Ok(_) => {
                        voice_typing.status = Some("ASR returned empty transcript".to_owned());
                    }
                    Err(e) => {
                        voice_typing.status = Some(format!("ASR error: {e}"));
                    }
                }
            }

            // Bidirectional SHA-256 anti-loop lazy-fetch clipboard sync
            clipboard_bridge.poll_and_sync(&video, sess);
        } else if let Some(mic) = &mut mic_recorder {
            mic.pause_and_clear();
        }

        // Drain newest decoded video frame (zero buffering: single packet in -> single frame out!)
        if let (Some(sess), Some(dec)) = (&active_session, &mut active_decoder) {
            let mut latest_frame = None;
            while let Ok(vf) = sess.video_rx.try_recv() {
                match dec.decode_packet(&vf.payload, vf.timestamp_us as i64, vf.is_idr) {
                    Ok(Some(decoded)) => {
                        sess.telemetry.write().unwrap().waterfall.decode_ms =
                            decoded.decode_duration_us as f32 / 1000.0;
                        latest_frame = Some(decoded);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        warn!(error = %e, "decode error; requesting PLI IDR");
                        sess.request_idr("decoder-error");
                    }
                }
            }
            if let Some(decoded) = latest_frame {
                let frame_w = decoded.width();
                let frame_h = decoded.height();
                let codec_lbl = format!("{:?}", dec.codec());
                let t_upload = Instant::now();
                if let Err(e) = renderer.upload_decoded_frame(decoded) {
                    warn!(error = %e, "GPU video frame upload failed");
                } else {
                    let upload_ms = t_upload.elapsed().as_secs_f32() * 1000.0;
                    if ipc_bridge.is_some() && !ipc_stream_started_emitted {
                        ipc_stream_started_emitted = true;
                        IpcBridge::emit(&IpcEvent::StreamStarted {
                            width: frame_w,
                            height: frame_h,
                            codec: codec_lbl,
                        });
                    }
                    let label = renderer.render_path_label();
                    let mut tel = sess.telemetry.write().unwrap();
                    tel.waterfall.render_ms = upload_ms;
                    if tel.render_path_label != label {
                        tel.render_path_label = label.to_owned();
                    }
                }
            }
        }

        // Install background-loaded system CJK font once ready (zero stall on first frame!)
        if let Some(cjk_defs) = cjk_font_loader.try_take_ready() {
            egui_ctx.set_fonts(cjk_defs);
        }

        // Poll `--session-ipc` parent commands (Disconnect / SendFile / CancelFile / ToggleCamera / StdinEof)
        if let Some(bridge) = &ipc_bridge {
            while let Some(cmd) = bridge.try_recv() {
                match cmd {
                    IpcCommand::Disconnect | IpcCommand::Cancel | IpcCommand::StdinEof => {
                        camera_pumper.stop(active_session.as_deref());
                        disconnect_session(
                            &mut active_session,
                            &mut active_decoder,
                            &mut renderer,
                            audio_player.as_mut(),
                            mic_recorder.as_mut(),
                            &mut clipboard_bridge,
                            &mut voice_typing,
                            &mut active_virtual_display_id,
                            &sdl,
                            &window,
                            &mut mouse_captured,
                        );
                        IpcBridge::emit(&IpcEvent::Disconnected {
                            reason: "parent_closed".into(),
                        });
                        break 'main_loop;
                    }
                    IpcCommand::SendFile {
                        path,
                        rate_limit_mbps,
                    } => {
                        if let Some(sess) = &active_session {
                            let rate = rate_limit_mbps
                                .unwrap_or(client_settings.file_transfer.rate_limit_mbps);
                            sess.send_file(PathBuf::from(path), rate);
                        }
                    }
                    IpcCommand::CancelFile { transfer_id } => {
                        if let Some(sess) = &active_session {
                            sess.cancel_file_transfer(transfer_id);
                        }
                    }
                    IpcCommand::ToggleCamera { enabled } => {
                        if let Some(sess) = &active_session {
                            if enabled {
                                camera_pumper.start(
                                    sess,
                                    &client_settings.camera.device,
                                    client_settings.camera.width,
                                    client_settings.camera.height,
                                    client_settings.camera.fps,
                                );
                            } else {
                                camera_pumper.stop(Some(sess));
                            }
                            IpcBridge::emit(&IpcEvent::CameraState {
                                active: camera_pumper.is_active(),
                                frames_sent: camera_pumper.frames_sent(),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }

        // Zero performance regression rule:
        // When streaming with `OsdDisplayMode::Hidden` and Voice Typing closed, SKIP egui layout & paint completely!
        let needs_egui =
            active_session.is_none() || osd_mode != OsdDisplayMode::Hidden || voice_typing.open;
        let mut pending_actions = Vec::new();
        let egui_overlay = if needs_egui {
            let mut raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(frame_rect_w, frame_rect_h),
                )),
                time: Some(start_epoch.elapsed().as_secs_f64()),
                modifiers: egui_modifiers,
                events: std::mem::take(&mut egui_events),
                ..Default::default()
            };
            raw_input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(frame_ppp);

            let now = Instant::now();
            let gamepads_snapshot = gamepad_mgr
                .as_ref()
                .map(SdlGamepadManager::connected_infos)
                .unwrap_or_default();
            let render_path_label = renderer.render_path_label();
            let audio_muted = audio_player.as_ref().is_some_and(|a| a.muted);
            let audio_volume = audio_player.as_ref().map(|a| a.volume).unwrap_or(1.0);
            let mic_transmitting = match voice_mode {
                VoiceInputMode::Muted => false,
                VoiceInputMode::PushToTalk => ptt_held,
                VoiceInputMode::Vad => mic_rms_dbfs > client_settings.audio.vad_threshold_db as f32,
                VoiceInputMode::OpenMic => true,
            };

            let full_output = egui_ctx.run(raw_input, |ctx| {
                if let Some(sess) = &active_session {
                    let mut tel = sess.telemetry.write().unwrap();
                    let dec_name = active_decoder
                        .as_ref()
                        .map(VideoDecoder::backend_name)
                        .unwrap_or_else(|| "none".to_owned());
                    let active_video = sess.active_video_config.read().unwrap().clone();
                    let active_audio_layout = *sess.active_audio_layout.read().unwrap();
                    let negotiated_codecs = sess
                        .negotiated
                        .effective_capabilities
                        .as_ref()
                        .map(|c| c.video_codecs.as_slice())
                        .unwrap_or(&[]);
                    let ui_ctx = InStreamUiContext {
                        active_preset,
                        active_video: &active_video,
                        active_audio_layout,
                        audio_muted,
                        audio_volume,
                        host_speakers_muted,
                        voice_mode,
                        mic_transmitting,
                        mic_rms_dbfs,
                        aec_enabled: sess.is_aec_enabled(),
                        aec_backend: sess.aec_backend_name(),
                        clipboard_sync_enabled: clipboard_bridge.enabled,
                        clipboard_status: &clipboard_bridge.status,
                        voice_typing_open: voice_typing.open,
                        active_virtual_display_id,
                        mouse_captured,
                        view_only,
                        camera_active: camera_pumper.is_active(),
                        camera_frames_sent: camera_pumper.frames_sent(),
                        active_file_transfers: &active_file_transfers,
                        file_path_input: &mut file_path_input,
                        pending_power_confirm: &mut pending_power_confirm,
                        power_status: power_status.as_deref(),
                        decoder_backend: &dec_name,
                        render_path_label,
                        negotiated_codecs,
                        host_health_checks: &sess.negotiated.health_checks,
                        gamepads: &gamepads_snapshot,
                        show_health_drawer: &mut show_health_drawer,
                        hud_theme,
                        hud_locale,
                        hud_position,
                        hud_opacity_percent,
                        compact_hud_mode,
                        drawer_tab: &mut hud_drawer_tab,
                    };
                    if osd_mode != OsdDisplayMode::Hidden {
                        pending_actions
                            .extend(ui::draw_in_stream_osd(ctx, osd_mode, &mut tel, ui_ctx, now));
                    }
                    if voice_typing.open {
                        pending_actions.extend(ui::draw_voice_typing_window(
                            ctx,
                            &mut voice_typing,
                            hud_theme,
                            hud_locale,
                        ));
                    }
                } else {
                    pending_actions = ui::draw_dashboard(ctx, &mut dashboard);
                }
            });

            let effective_ppp = full_output.pixels_per_point;
            let clipped_primitives = egui_ctx.tessellate(full_output.shapes, effective_ppp);
            Some(EguiOverlayFrame {
                clipped_primitives,
                textures_delta: full_output.textures_delta,
                screen_descriptor: ScreenDescriptor {
                    size_in_pixels: [frame_pix_w.max(1), frame_pix_h.max(1)],
                    pixels_per_point: effective_ppp,
                },
            })
        } else {
            None
        };

        let t_present = Instant::now();
        renderer.render_frame(egui_overlay);
        if let Some(sess) = &active_session {
            let present_ms = t_present.elapsed().as_secs_f32() * 1000.0;
            let mut tel = sess.telemetry.write().unwrap();
            // Smooth render time EMA (upload + present)
            tel.waterfall.render_ms = (tel.waterfall.render_ms * 0.7) + (present_ms * 0.3);
        }

        // Process UI actions cleanly outside egui borrow
        for act in pending_actions {
            match act {
                UiAction::RefreshDiscovery => {
                    dashboard.host_cards = rt.block_on(discover_unified_hosts(
                        &known_hosts,
                        Duration::from_millis(600),
                    ));
                }
                UiAction::WakeOnLan { display_name, mac } => {
                    match rt.block_on(wake_host_wol(mac)) {
                        Ok(()) => {
                            dashboard.status_banner = Some(format!(
                                "Sent Wake-on-LAN magic packet to {display_name} ({})",
                                format_mac(mac)
                            ));
                        }
                        Err(e) => {
                            dashboard.status_banner =
                                Some(format!("Wake-on-LAN failed for {display_name}: {e}"));
                        }
                    }
                }
                UiAction::ConnectDirect {
                    addr,
                    udp_port,
                    preset,
                    codec,
                    audio_layout,
                    prefer_hdr10,
                    prefer_yuv444,
                } => match addr.parse::<SocketAddr>() {
                    Ok(tcp_addr) => {
                        let mut opts = ConnectOptions::direct_lan(tcp_addr, udp_port, preset);
                        opts.preferred_codec = codec;
                        opts.preferred_audio_layout = audio_layout;
                        opts.prefer_hdr10 = prefer_hdr10;
                        opts.prefer_yuv444 = prefer_yuv444;
                        opts.target_width = cli.width;
                        opts.target_height = cli.height;
                        opts.target_fps = cli.fps;
                        try_start_session(
                            &rt,
                            &client_identity,
                            opts,
                            client_settings.video.decoder_mode,
                            &mut dashboard,
                            &mut known_hosts,
                            &known_hosts_path,
                            &mut active_session,
                            &mut active_decoder,
                            &mut pending_connect_opts,
                            &mut active_preset,
                            gamepad_mgr.as_ref(),
                        );
                        if active_session.is_some() {
                            osd_mode = OsdDisplayMode::MicroPill;
                            mouse_captured = true;
                            sdl.mouse().set_relative_mouse_mode(&window, true);
                        }
                    }
                    Err(e) => {
                        dashboard.status_banner = Some(format!("Invalid host:port '{addr}': {e}"));
                    }
                },
                UiAction::ConnectCard {
                    card,
                    preset,
                    codec,
                    audio_layout,
                    prefer_hdr10,
                    prefer_yuv444,
                } => {
                    let opts = ConnectOptions {
                        client_name: "PrismLink-Desktop".into(),
                        candidates: card.endpoints.clone(),
                        expected_host_id: if card.platform_os == "tailscale" {
                            None
                        } else {
                            Some(card.host_id)
                        },
                        pairing_pin: None,
                        preset,
                        preferred_codec: codec,
                        prefer_auto_codec: client_settings.video.codec == CodecPreference::Auto,
                        preferred_audio_layout: audio_layout,
                        prefer_hdr10,
                        prefer_yuv444,
                        target_width: cli.width,
                        target_height: cli.height,
                        target_fps: cli.fps,
                        bitrate_kbps: Some(client_settings.video.bitrate_kbps),
                        mute_host_speakers: client_settings.audio.mute_host_speakers,
                        abr_enabled: client_settings.video.abr_enabled,
                        enable_camera_uplink: client_settings.camera.enabled,
                        app_id: "desktop".into(),
                        quit_app_on_disconnect: client_settings.session.quit_app_on_disconnect,
                        clipboard_enabled: client_settings.clipboard.enabled,
                        clipboard_direction: client_settings.clipboard.direction,
                        file_save_dir: PathBuf::from(
                            &client_settings.file_transfer.default_save_dir,
                        ),
                        file_max_mb: client_settings.file_transfer.max_file_mb,
                        file_rate_limit_mbps: client_settings.file_transfer.rate_limit_mbps,
                    };
                    try_start_session(
                        &rt,
                        &client_identity,
                        opts,
                        client_settings.video.decoder_mode,
                        &mut dashboard,
                        &mut known_hosts,
                        &known_hosts_path,
                        &mut active_session,
                        &mut active_decoder,
                        &mut pending_connect_opts,
                        &mut active_preset,
                        gamepad_mgr.as_ref(),
                    );
                    if let Some(sess) = &active_session {
                        // Persist discovered WoL MAC into known_hosts alongside connected address
                        if let Some(mac) = card.wol_mac {
                            let disc = prismlink_net::DiscoveredHost {
                                host_id: sess.host_id,
                                display_name: sess.host_name.clone(),
                                platform_os: card.platform_os.clone(),
                                wol_mac: Some(mac),
                                endpoints: card.endpoints,
                            };
                            known_hosts.upsert_from_discovered(&disc, preset);
                            let _ = known_hosts.save(&known_hosts_path);
                        }
                        osd_mode = OsdDisplayMode::MicroPill;
                        mouse_captured = true;
                        sdl.mouse().set_relative_mouse_mode(&window, true);
                    }
                }
                UiAction::SubmitPin(pin) => {
                    if let Some(mut opts) = pending_connect_opts.clone() {
                        opts.pairing_pin = Some(pin);
                        try_start_session(
                            &rt,
                            &client_identity,
                            opts,
                            client_settings.video.decoder_mode,
                            &mut dashboard,
                            &mut known_hosts,
                            &known_hosts_path,
                            &mut active_session,
                            &mut active_decoder,
                            &mut pending_connect_opts,
                            &mut active_preset,
                            gamepad_mgr.as_ref(),
                        );
                        if active_session.is_some() {
                            dashboard.pin_prompt = None;
                            osd_mode = OsdDisplayMode::MicroPill;
                            mouse_captured = true;
                            sdl.mouse().set_relative_mouse_mode(&window, true);
                        }
                    }
                }
                UiAction::CancelPin => {
                    dashboard.pin_prompt = None;
                    pending_connect_opts = None;
                }
                UiAction::SwitchPreset(p) => {
                    active_preset = p;
                    match p {
                        ScenePreset::Studio444 => {
                            client_settings.input.mouse_mode = MouseMode::AbsoluteDesktop;
                            if mouse_captured {
                                mouse_captured = false;
                                sdl.mouse().set_relative_mouse_mode(&window, false);
                            }
                        }
                        _ => {
                            client_settings.input.mouse_mode = MouseMode::RelativeGame;
                        }
                    }
                    if let Some(sess) = &active_session {
                        sess.reconfigure_preset(p);
                    }
                }
                UiAction::SwitchCodec(new_codec) => {
                    if let Some(sess) = &active_session {
                        let mut video = sess.active_video_config.read().unwrap().clone();
                        video.codec = new_codec;
                        sess.reconfigure_stream(active_preset, video, None);
                        match VideoDecoder::new(new_codec, client_settings.video.decoder_mode) {
                            Ok(dec) => {
                                info!(
                                    codec = ?new_codec,
                                    decoder = %dec.backend_name(),
                                    "Live codec hot-switched"
                                );
                                active_decoder = Some(dec);
                                sess.request_idr("codec-hot-switch");
                            }
                            Err(e) => {
                                warn!(error = %e, codec = ?new_codec, "Failed to switch VideoDecoder");
                            }
                        }
                    }
                }
                UiAction::SetBitrateKbps(kbps) => {
                    if let Some(sess) = &active_session {
                        sess.reconfigure_bitrate_kbps(kbps);
                    }
                }
                UiAction::ToggleHdr10(enable) => {
                    if let Some(sess) = &active_session {
                        let mut video = sess.active_video_config.read().unwrap().clone();
                        video.color_space = if enable {
                            ColorSpace::Bt2020Hdr10
                        } else {
                            ColorSpace::Bt709Sdr
                        };
                        sess.reconfigure_stream(active_preset, video, None);
                    }
                }
                UiAction::ToggleYuv444(enable) => {
                    if let Some(sess) = &active_session {
                        let mut video = sess.active_video_config.read().unwrap().clone();
                        video.chroma = if enable {
                            ChromaSubsampling::Yuv444
                        } else {
                            ChromaSubsampling::Yuv420
                        };
                        video.static_frame_downclock = enable;
                        sess.reconfigure_stream(active_preset, video, None);
                    }
                }
                UiAction::SwitchAudioLayout(layout) => {
                    if let Some(sess) = &active_session {
                        sess.reconfigure_audio_layout(layout);
                    }
                    if let Some(player) = &mut audio_player {
                        player.ensure_channels(layout.channels());
                    }
                }
                UiAction::SetAudioMuted(muted) => {
                    if let Some(player) = &mut audio_player {
                        player.muted = muted;
                    }
                }
                UiAction::SetAudioVolume(vol) => {
                    if let Some(player) = &mut audio_player {
                        player.volume = vol.clamp(0.0, 2.0);
                    }
                }
                UiAction::SetHostSpeakersMuted(muted) => {
                    host_speakers_muted = muted;
                    if let Some(sess) = &active_session {
                        sess.set_host_audio_mute(muted);
                    }
                }
                UiAction::ToggleViewOnly(vo) => {
                    view_only = vo;
                    if view_only && mouse_captured {
                        mouse_captured = false;
                        sdl.mouse().set_relative_mouse_mode(&window, false);
                    }
                }
                UiAction::ToggleCameraUplink(enable) => {
                    if let Some(sess) = &active_session {
                        if enable {
                            camera_pumper.start(
                                sess,
                                &client_settings.camera.device,
                                client_settings.camera.width,
                                client_settings.camera.height,
                                client_settings.camera.fps,
                            );
                        } else {
                            camera_pumper.stop(Some(sess));
                        }
                    }
                }
                UiAction::SendSpecialKey(action) => {
                    if let Some(sess) = &active_session {
                        sess.send_special_key(action);
                    }
                }
                UiAction::SendRemotePower { action, dry_run } => {
                    if let Some(sess) = &active_session {
                        sess.send_remote_power(action, dry_run);
                    }
                }
                UiAction::SendFilePath(path_str) => {
                    if let Some(sess) = &active_session {
                        sess.send_file(
                            PathBuf::from(&path_str),
                            client_settings.file_transfer.rate_limit_mbps,
                        );
                        file_path_input.clear();
                    }
                }
                UiAction::CancelFileTransfer(tid) => {
                    if let Some(sess) = &active_session {
                        sess.cancel_file_transfer(tid);
                    }
                }
                UiAction::SetVoiceMode(mode) => {
                    voice_mode = mode;
                    if mode == VoiceInputMode::Muted
                        && !voice_typing.recording
                        && let Some(mic) = &mut mic_recorder
                    {
                        mic.pause_and_clear();
                    }
                }
                UiAction::SetAecEnabled(enabled) => {
                    if let Some(sess) = &active_session {
                        sess.set_aec_enabled(enabled);
                    }
                }
                UiAction::SetClipboardSync(enabled) => {
                    clipboard_bridge.enabled = enabled;
                    clipboard_bridge.status = if enabled {
                        "Idle (Lazy)".to_owned()
                    } else {
                        "Paused".to_owned()
                    };
                }
                UiAction::ToggleVoiceTypingWindow => {
                    voice_typing.open = !voice_typing.open;
                    if !voice_typing.open {
                        voice_typing.recording = false;
                    }
                }
                UiAction::SendAsrText(text) => {
                    if let Some(sess) = &active_session {
                        sess.send_asr_text(text.clone(), true);
                        voice_typing.status = Some(format!("Injected: \"{text}\""));
                    }
                }
                UiAction::ToggleAsrMicRecord => {
                    if voice_typing.recording {
                        voice_typing.recording = false;
                        if let Some(utt_16k) = voice_segmenter.flush()
                            && let Some(engine) = &asr_engine
                        {
                            let eng = Arc::clone(engine);
                            let tx = asr_result_tx.clone();
                            voice_typing.status = Some("Transcribing locally...".to_owned());
                            std::thread::spawn(move || {
                                let _ = tx.send(eng.transcribe_16k_mono(&utt_16k));
                            });
                        } else {
                            voice_typing.status = Some("Recording stopped (no speech)".to_owned());
                        }
                    } else {
                        let _ = voice_segmenter.flush();
                        voice_typing.recording = true;
                        voice_typing.status = Some("Listening (local 16kHz ASR)...".to_owned());
                    }
                }
                UiAction::CreateVirtualDisplay {
                    width,
                    height,
                    refresh_mhz,
                    hdr,
                } => {
                    if let Some(sess) = &active_session {
                        sess.create_virtual_display(width, height, refresh_mhz, hdr);
                        active_virtual_display_id = Some(1);
                    }
                }
                UiAction::DestroyVirtualDisplay => {
                    if let (Some(sess), Some(id)) =
                        (&active_session, active_virtual_display_id.take())
                    {
                        sess.destroy_virtual_display(id);
                    }
                }
                UiAction::TestGamepadRumble(slot) => {
                    if let Some(mgr) = &mut gamepad_mgr {
                        mgr.apply_haptics(slot, 38_000, 24_000, 18_000, 18_000, 220);
                    }
                }
                UiAction::RequestIdr => {
                    if let Some(sess) = &active_session {
                        sess.request_idr("user-osd-force-idr");
                    }
                }
                UiAction::ToggleMouseCapture => {
                    if active_session.is_some() {
                        mouse_captured = !mouse_captured;
                        sdl.mouse().set_relative_mouse_mode(&window, mouse_captured);
                    }
                }
                UiAction::SetOsdMode(m) => {
                    if matches!(
                        m,
                        OsdDisplayMode::StatusDot
                            | OsdDisplayMode::MicroPill
                            | OsdDisplayMode::DetailedBar
                            | OsdDisplayMode::Hidden
                    ) {
                        compact_hud_mode = m;
                        client_settings.ui.hud_default_mode = match m {
                            OsdDisplayMode::Hidden => "hidden",
                            OsdDisplayMode::StatusDot => "status_dot",
                            OsdDisplayMode::DetailedBar => "detailed_bar",
                            _ => "micro_pill",
                        }
                        .to_owned();
                        let _ = client_settings.save_atomic(&settings_path);
                    }
                    osd_mode = m;
                }
                UiAction::SetHudPosition(pos) => {
                    hud_position = pos;
                    client_settings.ui.hud_position = pos.as_str().to_owned();
                    let _ = client_settings.save_atomic(&settings_path);
                }
                UiAction::SetHudOpacity(pct) => {
                    hud_opacity_percent = pct.clamp(30, 100);
                    client_settings.ui.hud_opacity_percent = hud_opacity_percent;
                    let _ = client_settings.save_atomic(&settings_path);
                }
                UiAction::Disconnect => {
                    camera_pumper.stop(active_session.as_deref());
                    disconnect_session(
                        &mut active_session,
                        &mut active_decoder,
                        &mut renderer,
                        audio_player.as_mut(),
                        mic_recorder.as_mut(),
                        &mut clipboard_bridge,
                        &mut voice_typing,
                        &mut active_virtual_display_id,
                        &sdl,
                        &window,
                        &mut mouse_captured,
                    );
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::Disconnected {
                            reason: "user_requested".into(),
                        });
                        break 'main_loop;
                    }
                }
            }
        }

        // Prevent spinning at 100% CPU when idle on Dashboard; when streaming keep loop crisp.
        if active_session.is_none() {
            std::thread::sleep(Duration::from_millis(8));
        } else {
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    if let Some(sess) = active_session.take() {
        sess.disconnect();
        if ipc_bridge.is_some() {
            IpcBridge::emit(&IpcEvent::Disconnected {
                reason: "window_closed".into(),
            });
        }
    }
    drop(renderer);
    let _ = &mut window;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn try_start_session(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    opts: ConnectOptions,
    decoder_pref: DecoderPreference,
    dashboard: &mut DashboardState,
    known_hosts: &mut KnownHostStore,
    known_hosts_path: &std::path::Path,
    active_session: &mut Option<Box<ActiveClientSession>>,
    active_decoder: &mut Option<VideoDecoder>,
    pending_opts: &mut Option<ConnectOptions>,
    active_preset: &mut ScenePreset,
    gamepad_mgr: Option<&SdlGamepadManager>,
) {
    let preset = opts.preset;
    match rt.block_on(connect_to_host(identity, opts.clone())) {
        Ok(ConnectOutcome::Connected(sess)) => {
            match VideoDecoder::new(sess.negotiated_codec, decoder_pref) {
                Ok(dec) => {
                    info!(
                        host = %sess.host_name,
                        codec = ?sess.negotiated_codec,
                        audio = ?*sess.active_audio_layout.read().unwrap(),
                        decoder = %dec.backend_name(),
                        health_checks = sess.negotiated.health_checks.len(),
                        "Streaming session active"
                    );
                    if let Some(mgr) = gamepad_mgr {
                        mgr.attach_all_to_session(&sess);
                    }
                    let udp_port = opts
                        .candidates
                        .first()
                        .map(|c| c.udp_addr.port())
                        .unwrap_or(DEFAULT_UDP_PORT);
                    known_hosts.upsert_connected(
                        sess.host_id,
                        &sess.host_name,
                        "prismlink",
                        sess.host_tcp_addr,
                        udp_port,
                        preset,
                    );
                    let _ = known_hosts.save(known_hosts_path);

                    *active_decoder = Some(dec);
                    *active_session = Some(sess);
                    *active_preset = preset;
                    dashboard.status_banner = None;
                    dashboard.pin_prompt = None;
                    *pending_opts = None;
                }
                Err(e) => {
                    sess.disconnect();
                    dashboard.status_banner = Some(format!("Decoder init failed: {e}"));
                }
            }
        }
        Ok(ConnectOutcome::PinRequired {
            host_name,
            host_fingerprint,
            ..
        }) => {
            *pending_opts = Some(opts);
            dashboard.pin_prompt = Some(PinModalState {
                host_name,
                host_fingerprint,
                pin_input: String::new(),
                error_msg: None,
            });
        }
        Err(e) => {
            if let Some(modal) = &mut dashboard.pin_prompt {
                modal.error_msg = Some(e.to_string());
            } else {
                dashboard.status_banner = Some(format!("Connection failed: {e}"));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn disconnect_session(
    active_session: &mut Option<Box<ActiveClientSession>>,
    active_decoder: &mut Option<VideoDecoder>,
    renderer: &mut WgpuVideoRenderer,
    audio_player: Option<&mut SdlAudioPlayer>,
    mic_recorder: Option<&mut SdlMicRecorder>,
    clipboard_bridge: &mut ClientClipboardBridge,
    voice_typing: &mut VoiceTypingState,
    active_virtual_display_id: &mut Option<u32>,
    sdl: &sdl3::Sdl,
    window: &sdl3::video::Window,
    mouse_captured: &mut bool,
) {
    if let Some(sess) = active_session.take() {
        sess.disconnect();
    }
    *active_decoder = None;
    renderer.clear_video_frame();
    if let Some(player) = audio_player {
        player.clear();
    }
    if let Some(mic) = mic_recorder {
        mic.pause_and_clear();
    }
    clipboard_bridge.reset();
    voice_typing.open = false;
    voice_typing.recording = false;
    *active_virtual_display_id = None;
    *mouse_captured = false;
    sdl.mouse().set_relative_mouse_mode(window, false);
}

#[allow(clippy::too_many_arguments)]
fn run_headless_benchmark(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    tcp_addr: SocketAddr,
    udp_port: u16,
    pin: Option<String>,
    preset: ScenePreset,
    codec: VideoCodec,
    prefer_auto_codec: bool,
    decoder_pref: DecoderPreference,
    render_backend: RenderBackendPreference,
    audio_layout: AudioChannelLayout,
    prefer_hdr10: bool,
    prefer_yuv444: bool,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: Option<u32>,
    mute_host_speakers: bool,
    camera_test_pattern: bool,
    send_file: Option<PathBuf>,
    reconfigure_bitrate_kbps: Option<u32>,
    target_frames: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut opts = ConnectOptions::direct_lan(tcp_addr, udp_port, preset);
    opts.preferred_codec = codec;
    opts.prefer_auto_codec = prefer_auto_codec;
    opts.preferred_audio_layout = audio_layout;
    opts.prefer_hdr10 = prefer_hdr10;
    opts.prefer_yuv444 = prefer_yuv444;
    opts.target_width = width;
    opts.target_height = height;
    opts.target_fps = fps;
    opts.bitrate_kbps = bitrate_kbps;
    opts.mute_host_speakers = mute_host_speakers;
    opts.enable_camera_uplink = camera_test_pattern;
    opts.pairing_pin = pin;

    let sess = match rt.block_on(connect_to_host(identity, opts))? {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired {
            host_fingerprint, ..
        } => {
            return Err(format!("Host requires --pin (fingerprint {host_fingerprint})").into());
        }
    };

    let mut camera_pumper = CameraUplinkPumper::new();
    if camera_test_pattern {
        camera_pumper.start(&sess, "synthetic://colorbar-720p30", 1280, 720, 30);
    }
    let mut file_upload_done = send_file.is_none();
    if let Some(ref fpath) = send_file {
        let tid = sess.send_file(fpath.clone(), 50);
        info!(transfer_id = tid, path = %fpath.display(), "Started headless file transfer verification");
    }
    let mut reconfigured_bitrate = false;

    let mut dec = VideoDecoder::new(sess.negotiated_codec, decoder_pref)?;
    let mut decoded_count: u32 = 0;
    let mut total_decode_us: u64 = 0;
    let mut max_decode_us: u32 = 0;
    let mut total_bytes: u64 = 0;
    let mut drm_prime_frames: u32 = 0;
    let mut dmabuf_zero_copy_hits: u32 = 0;
    let mut audio_frames: u32 = 0;
    let mut audio_channels: u16 = 0;

    // On Linux, also verify live `VulkanDmaBufImporter` zero-copy import / latched fallback on real frames
    // EXCEPT when `RenderBackendPreference::Compatibility` is selected (must bypass Vulkan DMA-BUF cleanly!).
    #[cfg(target_os = "linux")]
    let mut headless_vk_probe = if render_backend == RenderBackendPreference::Compatibility {
        None
    } else {
        let vk_inst = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        rt.block_on(vk_inst.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok()
        .and_then(|adapter| {
            let supports_16bit = adapter
                .features()
                .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
            let req = if supports_16bit {
                wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
            } else {
                wgpu::Features::empty()
            };
            crate::vulkan_dmabuf::create_vulkan_device_with_dmabuf_extensions(
                &adapter,
                req,
                |fut| rt.block_on(fut),
            )
            .ok()
            .map(|(dev, q, enabled)| {
                (
                    dev,
                    q,
                    supports_16bit,
                    crate::vulkan_dmabuf::VulkanDmaBufImporter::new(enabled),
                    false,
                )
            })
        })
    };

    let t_start = Instant::now();

    let mut last_pli_at: Option<Instant> = None;
    let mut pli_count: u32 = 0;

    let mut idle_nudges: u32 = 0;
    while decoded_count < target_frames {
        while let Ok(pcm) = sess.audio_rx.try_recv() {
            audio_frames += 1;
            audio_channels = pcm.channels;
        }
        camera_pumper.tick(&sess);
        while let Ok(fev) = sess.file_event_rx.try_recv() {
            match fev {
                ClientFileTransferEvent::Completed {
                    direction,
                    filename,
                    saved_path,
                    ..
                } => {
                    info!(%direction, %filename, %saved_path, "Headless file transfer verified SHA-256 OK");
                    file_upload_done = true;
                }
                ClientFileTransferEvent::Failed {
                    direction,
                    filename,
                    reason,
                    ..
                } => {
                    return Err(format!(
                        "Headless file transfer failed ({direction} {filename}): {reason}"
                    )
                    .into());
                }
                _ => {}
            }
        }
        if !reconfigured_bitrate
            && decoded_count >= target_frames / 2
            && let Some(new_br) = reconfigure_bitrate_kbps
        {
            reconfigured_bitrate = true;
            sess.reconfigure_bitrate_kbps(new_br);
            info!(
                new_bitrate_kbps = new_br,
                "Triggered mid-stream bitrate reconfigure"
            );
        }

        let vf = match sess.video_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(vf) => {
                idle_nudges = 0;
                vf
            }
            Err(e) if e.is_timeout() => {
                idle_nudges += 1;
                if idle_nudges > 20 {
                    return Err("Timed out waiting for video frames from Host".into());
                }
                // Oscillate relative mouse pointer so damage-driven Wayland desktops emit live frames
                let step = if idle_nudges.is_multiple_of(2) {
                    24
                } else {
                    -24
                };
                sess.send_relative_mouse(step, step / 2);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        total_bytes += vf.payload.len() as u64;
        if std::env::var("PRISMLINK_TEST_ABS_INPUT").as_deref() == Ok("1") {
            if decoded_count == 5 {
                sess.send_absolute_mouse(0.5, 0.5, 0);
                sess.send_discrete(DiscreteEventKind::MouseButton {
                    button: 1,
                    pressed: true,
                });
                sess.send_discrete(DiscreteEventKind::MouseButton {
                    button: 1,
                    pressed: false,
                });
            } else if decoded_count == 10 {
                sess.send_absolute_mouse(0.35, 0.40, 0);
                for hid in [0x13u16, 0x0Eu16] {
                    // 'p', 'k'
                    sess.send_discrete(DiscreteEventKind::Key {
                        hid_usage: hid,
                        pressed: true,
                    });
                    sess.send_discrete(DiscreteEventKind::Key {
                        hid_usage: hid,
                        pressed: false,
                    });
                }
            }
        } else {
            // Oscillate relative mouse delta to exercise full-duplex FPS input & keep Wayland cursor visible
            let dx = if decoded_count.is_multiple_of(2) {
                16
            } else {
                -16
            };
            let dy = if decoded_count.is_multiple_of(2) {
                8
            } else {
                -8
            };
            sess.send_relative_mouse(dx, dy);
        }

        match dec.decode_packet(&vf.payload, vf.timestamp_us as i64, vf.is_idr) {
            Ok(Some(mut df)) => {
                decoded_count += 1;
                total_decode_us += u64::from(df.decode_duration_us);
                max_decode_us = max_decode_us.max(df.decode_duration_us);
                if df.drm_prime_info().is_some() {
                    drm_prime_frames += 1;
                }
                if decoded_count == 1 {
                    let drm_dbg = df.drm_prime_info().map(|d| {
                        format!(
                            "fourcc=0x{:08x} objects={} layers={} mod0=0x{:016x}",
                            d.drm_fourcc, d.num_objects, d.num_layers, d.object_modifiers[0]
                        )
                    });
                    let matrix = df.color_matrix();
                    let full_range = df.full_range();
                    let transfer = df.transfer_fn();
                    let planes = df.map_planes()?;
                    let (cy, cu, cv, min_y, max_y, min_u, max_u, min_v, max_v) =
                        sample_plane_stats(&planes);
                    info!(
                        width = planes.width,
                        height = planes.height,
                        layout = ?planes.layout,
                        ?matrix,
                        full_range,
                        ?transfer,
                        drm_prime = ?drm_dbg,
                        center_yuv = format_args!("({cy},{cu},{cv})"),
                        y_range = format_args!("{min_y}..{max_y}"),
                        u_range = format_args!("{min_u}..{max_u}"),
                        v_range = format_args!("{min_v}..{max_v}"),
                        decoder = %dec.backend_name(),
                        "First decoded frame verified"
                    );
                } else {
                    #[cfg(target_os = "linux")]
                    if let Some((vk_dev, vk_q, supports_16bit, importer, verified_sample)) =
                        &mut headless_vk_probe
                    {
                        let matrix = df.color_matrix();
                        let full_range = df.full_range();
                        let transfer = df.transfer_fn();
                        let layout = df.pixel_layout();
                        let df_arc = std::sync::Arc::new(df);
                        if let Some(imported) =
                            importer.try_import(vk_dev, &df_arc, *supports_16bit)
                        {
                            dmabuf_zero_copy_hits += 1;
                            if !*verified_sample {
                                *verified_sample = true;
                                let (center_rgba, top_max_luma) =
                                    crate::renderer::sample_zero_copy_textures_gpu(
                                        vk_dev,
                                        vk_q,
                                        &imported.tex_y,
                                        &imported.tex_uv,
                                        matrix,
                                        full_range,
                                        transfer,
                                        layout,
                                    );
                                info!(
                                    center_rgba = ?center_rgba,
                                    top_bar_max_r = top_max_luma,
                                    ?layout,
                                    "Zero-Copy DMA-BUF GPU WGSL shader readback verified"
                                );
                            }
                            let pin = imported;
                            vk_q.on_submitted_work_done(move || drop(pin));
                            let _ = vk_dev.poll(wgpu::PollType::Poll);
                        } else {
                            let _ = df_arc;
                        }
                    } else {
                        // Compatibility render backend: verify multi-plane CPU/GL texture mapping cleanly
                        let _ = df.map_planes()?;
                    }
                }
            }
            Ok(None) | Err(_) => {
                let can_pli = last_pli_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(80));
                if can_pli {
                    last_pli_at = Some(Instant::now());
                    pli_count += 1;
                    sess.request_idr("benchmark-decoder-ref-recovery");
                }
            }
        }
    }

    let elapsed = t_start.elapsed();
    let avg_fps = decoded_count as f64 / elapsed.as_secs_f64();
    let avg_decode_ms = (total_decode_us as f64 / decoded_count.max(1) as f64) / 1000.0;
    let max_decode_ms = max_decode_us as f64 / 1000.0;
    let avg_mbps = (total_bytes as f64 * 8.0) / (elapsed.as_secs_f64() * 1_000_000.0);
    let wf = sess.telemetry.read().unwrap().waterfall.clone();
    let rtt_ms = wf.network_rtt_ms;

    // If --send-file was passed, wait up to 5s for Host SHA-256 FileTransferComplete confirmation
    let ft_deadline = Instant::now() + Duration::from_secs(5);
    while !file_upload_done && Instant::now() < ft_deadline {
        if let Ok(fev) = sess.file_event_rx.recv_timeout(Duration::from_millis(50)) {
            match fev {
                ClientFileTransferEvent::Completed {
                    direction,
                    filename,
                    saved_path,
                    ..
                } => {
                    info!(%direction, %filename, %saved_path, "Headless file transfer verified SHA-256 OK");
                    file_upload_done = true;
                }
                ClientFileTransferEvent::Failed { reason, .. } => {
                    return Err(format!("Headless file transfer failed: {reason}").into());
                }
                _ => {}
            }
        }
    }
    if !file_upload_done {
        return Err("Timed out waiting for headless file transfer SHA-256 completion".into());
    }
    let cam_frames = camera_pumper.frames_sent();
    camera_pumper.stop(Some(&sess));

    info!(
        frames = decoded_count,
        elapsed_ms = elapsed.as_millis(),
        measured_fps = format_args!("{avg_fps:.1}"),
        host_capture_ms = format_args!("{:.2}", wf.capture_ms),
        host_convert_ms = format_args!("{:.2}", wf.convert_ms),
        host_encode_ms = format_args!("{:.2}", wf.encode_ms),
        host_is_sw = wf.is_software_encoder,
        avg_decode_ms = format_args!("{avg_decode_ms:.2}"),
        max_decode_ms = format_args!("{max_decode_ms:.2}"),
        network_rtt_ms = format_args!("{rtt_ms:.2}"),
        e2e_est_ms = format_args!("{:.2}", wf.capture_ms + wf.convert_ms + wf.encode_ms + rtt_ms * 0.5 + avg_decode_ms as f32),
        avg_bitrate_mbps = format_args!("{avg_mbps:.2}"),
        drm_prime_frames,
        dmabuf_zero_copy_hits,
        audio_frames,
        audio_channels,
        camera_frames_sent = cam_frames,
        pli_recoveries = pli_count,
        codec = ?dec.codec(),
        decoder = %dec.backend_name(),
        render_backend = ?render_backend,
        health_checks = sess.negotiated.health_checks.len(),
        "Phase 7 real-hardware E2E benchmark completed"
    );

    sess.disconnect();
    Ok(())
}

fn sample_plane_stats(planes: &MappedPlanesView<'_>) -> (u8, u8, u8, u8, u8, u8, u8, u8, u8) {
    let w = planes.width as usize;
    let h = planes.height as usize;
    let s0 = planes.plane0_stride as usize;
    let s1 = planes.plane1_stride as usize;
    let cx = w / 2;
    let cy = h / 2;

    match planes.layout {
        PixelLayout::Nv12 => {
            let center_y = planes.plane0[cy * s0 + cx];
            let center_u = planes.plane1[(cy / 2) * s1 + (cx & !1)];
            let center_v = planes.plane1[(cy / 2) * s1 + (cx & !1) + 1];
            let (mut min_y, mut max_y) = (255u8, 0u8);
            let (mut min_u, mut max_u) = (255u8, 0u8);
            let (mut min_v, mut max_v) = (255u8, 0u8);
            for y in (0..h).step_by(8) {
                let row = &planes.plane0[y * s0..y * s0 + w];
                for x in (0..w).step_by(8) {
                    min_y = min_y.min(row[x]);
                    max_y = max_y.max(row[x]);
                }
            }
            for y in (0..(h / 2)).step_by(4) {
                let row = &planes.plane1[y * s1..y * s1 + w];
                for x in (0..w).step_by(8) {
                    min_u = min_u.min(row[x]);
                    max_u = max_u.max(row[x]);
                    min_v = min_v.min(row[x + 1]);
                    max_v = max_v.max(row[x + 1]);
                }
            }
            (
                center_y, center_u, center_v, min_y, max_y, min_u, max_u, min_v, max_v,
            )
        }
        PixelLayout::P010 => {
            // Read top 8 MSB bits of 16-bit LE P010 samples for quick human-readable inspection
            let center_y = planes.plane0[cy * s0 + cx * 2 + 1];
            let center_u = planes.plane1[(cy / 2) * s1 + (cx & !1) * 2 + 1];
            let center_v = planes.plane1[(cy / 2) * s1 + ((cx & !1) + 1) * 2 + 1];
            let (mut min_y, mut max_y) = (255u8, 0u8);
            let (mut min_u, mut max_u) = (255u8, 0u8);
            let (mut min_v, mut max_v) = (255u8, 0u8);
            for y in (0..h).step_by(8) {
                let row = &planes.plane0[y * s0..y * s0 + w * 2];
                for x in (0..w).step_by(8) {
                    let v = row[x * 2 + 1];
                    min_y = min_y.min(v);
                    max_y = max_y.max(v);
                }
            }
            for y in (0..(h / 2)).step_by(4) {
                let row = &planes.plane1[y * s1..y * s1 + w * 2];
                for x in (0..w).step_by(8) {
                    let u = row[x * 2 + 1];
                    let v = row[(x + 1) * 2 + 1];
                    min_u = min_u.min(u);
                    max_u = max_u.max(u);
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                }
            }
            (
                center_y, center_u, center_v, min_y, max_y, min_u, max_u, min_v, max_v,
            )
        }
        PixelLayout::Yuv444p => {
            let (plane2, s2) = planes
                .plane2
                .map(|(p, s)| (p, s as usize))
                .unwrap_or((planes.plane1, s1));
            let center_y = planes.plane0[cy * s0 + cx];
            let center_u = planes.plane1[cy * s1 + cx];
            let center_v = plane2[cy * s2 + cx];
            let (mut min_y, mut max_y) = (255u8, 0u8);
            let (mut min_u, mut max_u) = (255u8, 0u8);
            let (mut min_v, mut max_v) = (255u8, 0u8);
            for y in (0..h).step_by(8) {
                let ry = &planes.plane0[y * s0..y * s0 + w];
                let ru = &planes.plane1[y * s1..y * s1 + w];
                let rv = &plane2[y * s2..y * s2 + w];
                for x in (0..w).step_by(8) {
                    min_y = min_y.min(ry[x]);
                    max_y = max_y.max(ry[x]);
                    min_u = min_u.min(ru[x]);
                    max_u = max_u.max(ru[x]);
                    min_v = min_v.min(rv[x]);
                    max_v = max_v.max(rv[x]);
                }
            }
            (
                center_y, center_u, center_v, min_y, max_y, min_u, max_u, min_v, max_v,
            )
        }
    }
}

fn load_or_create_client_identity() -> Result<IdentityKeypair, Box<dyn std::error::Error>> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
            std::path::PathBuf::from(home).join(".config")
        })
        .join("prismlink");
    let key_path = dir.join("client_identity.key");
    if key_path.exists() {
        let raw = std::fs::read(&key_path)?;
        if raw.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(&raw);
            return Ok(IdentityKeypair::from_seed(seed));
        }
    }
    std::fs::create_dir_all(&dir)?;
    let kp = IdentityKeypair::generate();
    std::fs::write(&key_path, kp.seed_bytes())?;
    Ok(kp)
}

fn sdl_mod_to_egui(m: Mod) -> egui::Modifiers {
    egui::Modifiers {
        alt: m.intersects(Mod::LALTMOD | Mod::RALTMOD),
        ctrl: m.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD),
        shift: m.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD),
        mac_cmd: false,
        command: m.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD),
    }
}

fn sdl_btn_to_egui(btn: SdlMouseButton) -> Option<egui::PointerButton> {
    match btn {
        SdlMouseButton::Left => Some(egui::PointerButton::Primary),
        SdlMouseButton::Right => Some(egui::PointerButton::Secondary),
        SdlMouseButton::Middle => Some(egui::PointerButton::Middle),
        _ => None,
    }
}

fn sdl_key_to_egui(key: Option<Keycode>) -> Option<egui::Key> {
    match key? {
        Keycode::Return => Some(egui::Key::Enter),
        Keycode::Backspace => Some(egui::Key::Backspace),
        Keycode::Tab => Some(egui::Key::Tab),
        Keycode::Escape => Some(egui::Key::Escape),
        Keycode::Delete => Some(egui::Key::Delete),
        Keycode::Left => Some(egui::Key::ArrowLeft),
        Keycode::Right => Some(egui::Key::ArrowRight),
        Keycode::Up => Some(egui::Key::ArrowUp),
        Keycode::Down => Some(egui::Key::ArrowDown),
        Keycode::Space => Some(egui::Key::Space),
        _ => None,
    }
}

const _: fn(Scancode) -> u16 = |s| s as u16;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_retry_gate_enforces_cooldown_and_deduplicates_errors() {
        let mut gate = MicRetryGate::new(Duration::from_secs(5));
        let t0 = Instant::now();
        assert!(gate.should_attempt(t0));
        assert!(gate.on_failure(t0, "No default audio device available"));
        // Within cooldown: do not retry
        assert!(!gate.should_attempt(t0 + Duration::from_secs(1)));
        assert!(!gate.should_attempt(t0 + Duration::from_millis(4999)));
        // After cooldown: retry allowed, identical error suppressed
        let t1 = t0 + Duration::from_secs(5);
        assert!(gate.should_attempt(t1));
        assert!(!gate.on_failure(t1, "No default audio device available"));
        // Different error string logs once
        let t2 = t1 + Duration::from_secs(5);
        assert!(gate.on_failure(t2, "PipeWire backend restarted"));
        // Recovery resets state
        gate.on_success();
        assert!(gate.should_attempt(t2));
        assert!(gate.on_failure(t2, "No default audio device available"));
    }

    #[test]
    fn egui_hidpi_geometry_keeps_logical_rect_and_mouse_coords_aligned() {
        // 150% HiDPI scaling: 1280x800 logical -> 1920x1200 physical
        let (ppp, rw, rh, sx, sy) = compute_egui_hidpi_geometry(1280, 800, 1920, 1200);
        assert!((ppp - 1.5).abs() < 1e-4);
        assert!((rw - 1280.0).abs() < 1e-3);
        assert!((rh - 800.0).abs() < 1e-3);
        assert!((sx - 1.0).abs() < 1e-4);
        assert!((sy - 1.0).abs() < 1e-4);
        // Fractional rounding edge case: 1000x700 logical -> 1250x876 physical
        let (ppp2, rw2, rh2, sx2, sy2) = compute_egui_hidpi_geometry(1000, 700, 1250, 876);
        assert!((ppp2 - 1.25).abs() < 1e-4);
        assert!((rw2 * ppp2 - 1250.0).abs() < 1e-3);
        assert!((rh2 * ppp2 - 876.0).abs() < 1e-3);
        assert!((1000.0 * sx2 - rw2).abs() < 1e-3);
        assert!((700.0 * sy2 - rh2).abs() < 1e-3);
    }
}
