mod camera;
mod decoder;
mod fonts;
mod hotkeys;
mod hud_snapshot;
mod ipc;
pub mod macos_key_grab;
mod recorder;
mod renderer;
mod theme;
mod ui;
#[cfg(target_os = "linux")]
mod vulkan_dmabuf;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, mpsc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use clap::Parser;
use egui_wgpu::ScreenDescriptor;
use prismlink_client_core::{
    ActiveClientSession, ChromaPreference, ClientAnnotationAction, ClientClipboardEvent,
    ClientControlHandoffEvent, ClientControlRole, ClientCursorCaptureState, ClientError,
    ClientFileBrowserOp, ClientFileTransferEvent, ClientSessionPermissions, ClientSettings,
    ClipboardDirection, CodecPreference, ConnectOptions, ConnectOutcome, ConnectProgressEvent,
    CursorMode, DecoderPreference, DisplayWindowMode, FpsMode, FrameRateMode, KnownHostStore,
    MicInputMode, MouseMode, RenderBackendPreference, ResolutionMode, ShortcutCaptureScope,
    TelemetryHudModel, connect_to_host, connect_to_host_with_progress,
    default_client_settings_path, discover_unified_hosts_with_relay, wake_host_wol,
};
use prismlink_media_common::{
    AudioChannelLayout, AudioDspConfig, ChromaSubsampling, ClipboardFormatMeta, ColorSpace,
    GamepadKind, LocalAsrEngine, ScenePreset, SubprocessLocalAsrEngine, VideoCodec,
    VoiceActivityDetector, VoiceSegmenter, apply_soft_clip_gain, compute_rms_dbfs, sha256_bytes,
};
use prismlink_net::{DEFAULT_UDP_PORT, format_mac};
use prismlink_protocol::{
    DiscreteEventKind, IdentityKeypair, LinkProfileKind, proto::RemotePowerAction,
};
use rand::RngCore;
use sdl3::audio::{AudioFormat, AudioSpec, AudioStreamOwner};
use sdl3::event::{Event, WindowEvent};
use sdl3::gamepad::{Axis as GpAxis, Button as GpButton, Gamepad, GamepadType};
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Keycode, Mod, Scancode};
use sdl3::mouse::MouseButton as SdlMouseButton;
use sdl3::sensor::SensorType;
use sdl3::video::WindowPos;
use tracing::{debug, info, warn};
use tracing_subscriber::EnvFilter;
use zeroize::Zeroizing;

use crate::camera::CameraUplinkPumper;
use crate::decoder::{DecodedVideoFrame, MappedPlanesView, PixelLayout, VideoDecoder};
use crate::fonts::BackgroundCjkFontLoader;
use crate::hotkeys::{HotkeyAction, HotkeyMatcher};
use crate::ipc::{IpcBridge, IpcCommand, IpcEvent};
use crate::macos_key_grab::{CapturedMacEvent, MacosKeyGrabStatus, MacosKeyGrabber};
use crate::renderer::{EguiOverlayFrame, WgpuVideoRenderer};
use crate::theme::{HudDrawerTab, HudLocale, HudPosition, HudTheme, OsdDisplayMode};
use crate::ui::{
    ChatUiState, ConnectedGamepadInfo, DashboardState, FileBrowserUiState, FileTransferUiItem,
    InStreamUiContext, LocalDirEntry, LocalDisplayHudItem, PendingFileOfferUi, PendingHandoffUi,
    PinModalState, ReconnectUiState, UiAction, VoiceInputMode, VoiceTypingState, WhiteboardStroke,
    WhiteboardUiState, apply_hud_theme_style,
};

use crate::recorder::{CaptureEvent, LocalStreamRecorder, RecordingSlot};

/// Zero-payload SDL3 custom wakeup event posted by `DecodeWorker` so the main render loop can
/// park in `SDL_WaitEventTimeout` instead of spinning with `thread::sleep(500us)`.
struct VideoFrameReadyWake;

static SDL_VIDEO_WAKE: OnceLock<sdl3::event::EventSender> = OnceLock::new();

/// Dedicated OS video decode worker (`prismlink-video-decode`) decoupling libavcodec decoding from
/// the SDL3 input/event and wgpu presentation loop with a 1-slot latest-frame-wins mailbox,
/// plus optional zero-reencode MKV/MP4 recording tap and one-shot PNG screenshot capture.
struct DecodeWorker {
    stop: Arc<AtomicBool>,
    want_drm_prime: Arc<AtomicBool>,
    latest_frame: Arc<Mutex<Option<(DecodedVideoFrame, VideoCodec)>>>,
    frame_dirty: Arc<AtomicBool>,
    backend_name: Arc<RwLock<String>>,
    recorder: Arc<RecordingSlot>,
    screenshot_req: Arc<Mutex<Option<mpsc::Sender<CaptureEvent>>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl DecodeWorker {
    fn spawn(
        sess: &ActiveClientSession,
        codec: VideoCodec,
        pref: DecoderPreference,
        want_drm_prime_init: bool,
    ) -> Result<Self, String> {
        Self::spawn_from_rx(
            sess.video_rx.clone(),
            Some(sess.telemetry.clone()),
            sess.clone_pli_handle_for_stream(0),
            codec,
            pref,
            want_drm_prime_init,
        )
    }

    fn spawn_from_rx(
        video_rx: crossbeam_channel::Receiver<prismlink_protocol::ReassembledVideoFrame>,
        telemetry: Option<Arc<RwLock<TelemetryHudModel>>>,
        pli_tx: Box<dyn Fn(&str) + Send>,
        codec: VideoCodec,
        pref: DecoderPreference,
        want_drm_prime_init: bool,
    ) -> Result<Self, String> {
        let mut decoder = VideoDecoder::new(codec, pref)?;
        decoder.set_want_drm_prime(want_drm_prime_init);
        let init_backend = decoder.backend_name();
        let stop = Arc::new(AtomicBool::new(false));
        let want_drm_prime = Arc::new(AtomicBool::new(want_drm_prime_init));
        let latest_frame: Arc<Mutex<Option<(DecodedVideoFrame, VideoCodec)>>> =
            Arc::new(Mutex::new(None));
        let frame_dirty = Arc::new(AtomicBool::new(false));
        let backend_name = Arc::new(RwLock::new(init_backend));
        let recorder = Arc::new(RecordingSlot::default());
        let screenshot_req = Arc::new(Mutex::new(None::<mpsc::Sender<CaptureEvent>>));

        let stop_bg = stop.clone();
        let drm_bg = want_drm_prime.clone();
        let latest_bg = latest_frame.clone();
        let dirty_bg = frame_dirty.clone();
        let backend_bg = backend_name.clone();
        let rec_bg = recorder.clone();
        let shot_req_bg = screenshot_req.clone();

        let join = std::thread::Builder::new()
            .name("prismlink-video-decode".into())
            .spawn(move || {
                // Require an initial IDR keyframe before feeding P-frames to FFmpeg/HW decoders
                // so a lost Frame 1 immediately triggers PLI instead of silently stalling on EAGAIN.
                let mut awaiting_idr = true;
                let mut last_decoded_frame_id: Option<u32> = None;
                while !stop_bg.load(Ordering::Acquire) {
                    let vf = match video_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(vf) => vf,
                        Err(e) if e.is_timeout() => {
                            // Still drain queued Opus audio frames during static-frame downclock pauses
                            rec_bg.write(None);
                            continue;
                        }
                        Err(_) => break,
                    };
                    // Wait-for-IDR gate: after any frame gap or decode error, skip orphaned P-frames
                    // instead of corrupting VideoToolbox/VA-API DPB and continuously nudge PLI
                    // (rate-limited downstream by `CLIENT_PLI_COOLDOWN`).
                    if let Some(prev_id) = last_decoded_frame_id
                        && vf.frame_id > prev_id.saturating_add(1)
                        && !vf.is_idr
                    {
                        awaiting_idr = true;
                        pli_tx("decode-frame-gap");
                    }
                    if awaiting_idr && !vf.is_idr {
                        pli_tx("awaiting-idr");
                        continue;
                    }
                    if awaiting_idr && vf.is_idr {
                        decoder.flush_buffers();
                    }
                    rec_bg.write(Some((&vf.payload, vf.timestamp_us, vf.is_idr)));
                    let pending_shot = shot_req_bg.lock().unwrap().is_some();
                    // Force CPU-mappable output for this single frame if a PNG screenshot was requested.
                    let use_drm = if pending_shot {
                        false
                    } else {
                        drm_bg.load(Ordering::Acquire)
                    };
                    decoder.set_want_drm_prime(use_drm);
                    match decoder.decode_packet(&vf.payload, vf.timestamp_us as i64, vf.is_idr) {
                        Ok(Some(mut decoded)) => {
                            awaiting_idr = false;
                            last_decoded_frame_id = Some(vf.frame_id);
                            // Offload `av_hwframe_transfer_data` (VideoToolbox / CPU upload path)
                            // onto this background decode thread so the SDL3 main thread NEVER stalls
                            // on synchronous GPU->CPU readbacks! Linux DRM-PRIME zero-copy (`use_drm`)
                            // stays completely untouched.
                            if !use_drm && let Err(e) = decoded.map_planes() {
                                warn!(error = %e, "background hwframe transfer failed");
                            }
                            if pending_shot && let Some(events) = shot_req_bg.lock().unwrap().take()
                            {
                                match crate::recorder::snapshot_decoded_frame(&mut decoded) {
                                    Ok(snap) => {
                                        let send = events.clone();
                                        let spawn_res = std::thread::Builder::new()
                                            .name("prismlink-png-save".into())
                                            .spawn(move || {
                                                let path = crate::recorder::default_capture_path(
                                                    "screenshot",
                                                    "png",
                                                );
                                                let result = crate::recorder::save_owned_planes_png(
                                                    snap, &path,
                                                );
                                                let _ = send.send(CaptureEvent::Screenshot(result));
                                            });
                                        if let Err(e) = spawn_res {
                                            let _ = events
                                                .send(CaptureEvent::Screenshot(Err(e.to_string())));
                                        }
                                    }
                                    Err(e) => {
                                        let _ = events.send(CaptureEvent::Screenshot(Err(e)));
                                    }
                                }
                            }
                            let hw_recovs = decoder.take_hw_recoveries();
                            if let Some(tel) = &telemetry {
                                let mut t = tel.write().unwrap();
                                t.waterfall.decode_ms = decoded.decode_duration_us as f32 / 1000.0;
                                if hw_recovs > 0 {
                                    t.hw_decoder_recoveries =
                                        t.hw_decoder_recoveries.saturating_add(hw_recovs);
                                }
                            }
                            let cur_name = decoder.backend_name();
                            if *backend_bg.read().unwrap() != cur_name {
                                *backend_bg.write().unwrap() = cur_name;
                            }
                            *latest_bg.lock().unwrap() = Some((decoded, decoder.codec()));
                            if !dirty_bg.swap(true, Ordering::AcqRel)
                                && let Some(sender) = SDL_VIDEO_WAKE.get()
                            {
                                let _ = sender.push_custom_event(VideoFrameReadyWake);
                            }
                        }
                        Ok(None) => {
                            if vf.is_idr {
                                awaiting_idr = false;
                                last_decoded_frame_id = Some(vf.frame_id);
                            } else if last_decoded_frame_id.is_none() {
                                awaiting_idr = true;
                                pli_tx("decoder-awaiting-idr");
                            } else {
                                last_decoded_frame_id = Some(vf.frame_id);
                            }
                            let hw_recovs = decoder.take_hw_recoveries();
                            if hw_recovs > 0
                                && let Some(tel) = &telemetry
                            {
                                let mut t = tel.write().unwrap();
                                t.hw_decoder_recoveries =
                                    t.hw_decoder_recoveries.saturating_add(hw_recovs);
                            }
                        }
                        Err(e) => {
                            awaiting_idr = true;
                            decoder.flush_buffers();
                            let hw_recovs = decoder.take_hw_recoveries();
                            if hw_recovs > 0
                                && let Some(tel) = &telemetry
                            {
                                let mut t = tel.write().unwrap();
                                t.hw_decoder_recoveries =
                                    t.hw_decoder_recoveries.saturating_add(hw_recovs);
                            }
                            warn!(error = %e, "decode error; flushing DPB and waiting for PLI IDR");
                            pli_tx("decoder-error");
                        }
                    }
                }
                stop_bg.store(true, Ordering::Release);
                rec_bg.shutdown();
                if let Some(events) = shot_req_bg.lock().unwrap().take() {
                    let _ = events.send(CaptureEvent::ScreenshotCancelled);
                }
            })
            .map_err(|e| format!("failed to spawn decode worker thread: {e}"))?;

        Ok(Self {
            stop,
            want_drm_prime,
            latest_frame,
            frame_dirty,
            backend_name,
            recorder,
            screenshot_req,
            join: Some(join),
        })
    }

    fn set_want_drm_prime(&self, want: bool) {
        self.want_drm_prime.store(want, Ordering::Release);
    }

    fn is_recording(&self) -> bool {
        self.recorder.active()
    }

    fn request_screenshot(&self, events: mpsc::Sender<CaptureEvent>) {
        let mut pending = self.screenshot_req.lock().unwrap();
        if self.stop.load(Ordering::Acquire) {
            let _ = events.send(CaptureEvent::ScreenshotCancelled);
        } else {
            *pending = Some(events);
        }
    }

    fn take_latest_frame(&self) -> Option<(DecodedVideoFrame, VideoCodec)> {
        if !self.frame_dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.latest_frame.lock().unwrap().take()
    }

    fn backend_name(&self) -> String {
        self.backend_name.read().unwrap().clone()
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Independent secondary OS window displaying a concurrent Host monitor (`stream_id` in `1..=3`).
/// Field order guarantees `renderer` (holding the `wgpu::Surface`) drops BEFORE `window`.
struct SecondaryDisplayWindow {
    stream_id: u8,
    display_id: u32,
    decoder: DecodeWorker,
    renderer: WgpuVideoRenderer,
    window: sdl3::video::Window,
}

fn create_wgpu_renderer_for_window(
    window: &sdl3::video::Window,
    render_backend: RenderBackendPreference,
    w: u32,
    h: u32,
) -> Result<WgpuVideoRenderer, String> {
    let create_gl =
        |win: &sdl3::video::Window, rw: u32, rh: u32| -> Result<WgpuVideoRenderer, String> {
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
            WgpuVideoRenderer::new(gl_surface, &gl_instance, rw, rh)
        };
    match render_backend {
        RenderBackendPreference::Compatibility => {
            info!(
                "Render backend configured to Compatibility (OpenGL/EGL); bypassing Vulkan DMA-BUF"
            );
            create_gl(window, w, h)
        }
        RenderBackendPreference::Vulkan => {
            let vk_instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..Default::default()
            });
            let vk_surface = unsafe {
                vk_instance
                    .create_surface_unsafe(
                        wgpu::SurfaceTargetUnsafe::from_window(window)
                            .map_err(|e| format!("wgpu Vulkan window handle failed: {e}"))?,
                    )
                    .map_err(|e| format!("wgpu Vulkan create_surface failed: {e}"))?
            };
            match WgpuVideoRenderer::new(vk_surface, &vk_instance, w, h) {
                Ok(r) => Ok(r),
                Err(vk_err) => {
                    warn!(
                        error = %vk_err,
                        "Explicit Vulkan renderer unavailable; safely falling back to OpenGL/EGL Compatibility mode"
                    );
                    create_gl(window, w, h)
                }
            }
        }
        RenderBackendPreference::Auto => {
            let primary_instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12,
                ..Default::default()
            });
            let primary_surface = unsafe {
                primary_instance
                    .create_surface_unsafe(
                        wgpu::SurfaceTargetUnsafe::from_window(window)
                            .map_err(|e| format!("wgpu primary window handle failed: {e}"))?,
                    )
                    .map_err(|e| format!("wgpu create_surface failed: {e}"))?
            };
            match WgpuVideoRenderer::new(primary_surface, &primary_instance, w, h) {
                Ok(r) => Ok(r),
                Err(primary_err) => {
                    warn!(
                        error = %primary_err,
                        "Primary Vulkan/Metal/DX12 renderer unavailable; falling back to OpenGL/EGL"
                    );
                    create_gl(window, w, h)
                }
            }
        }
    }
}

/// Pure helper deciding whether the main loop should execute `egui` + `wgpu` present this tick
/// (eliminates 1000-2000 FPS idle GPU spin while keeping video frames & HUD 100% responsive).
fn should_render_this_tick(
    has_new_video_frame: bool,
    ui_input_dirty: bool,
    needs_egui: bool,
    is_streaming: bool,
    since_last_render: Duration,
) -> bool {
    if has_new_video_frame || ui_input_dirty {
        return true;
    }
    if !is_streaming {
        // Dashboard idle repaint capped at ~30 Hz for smooth hover/caret without GPU spin
        return since_last_render >= Duration::from_millis(33);
    }
    // Streaming with HUD visible: refresh telemetry HUD at 5 Hz (200 ms) even on static screen
    needs_egui && since_last_render >= Duration::from_millis(200)
}

#[derive(Debug, Parser)]
#[command(
    name = "prismlink stream",
    about = "PrismLink ultra-low-latency native streaming player"
)]
struct ClientCli {
    /// Direct connect to `host:tcp_port` bypassing the Dashboard for rapid dev/benchmark loops.
    #[arg(long)]
    connect: Option<String>,

    /// Optional path to `client.toml` configuration file (overrides default platform location).
    #[arg(long)]
    config: Option<PathBuf>,

    /// Host UDP port when using `--connect` (default: 48990).
    #[arg(long, default_value_t = DEFAULT_UDP_PORT)]
    udp_port: u16,

    /// Optional 6-digit pairing PIN when using `--connect` (prefer `--pin-env` to avoid process argv exposure).
    #[arg(long)]
    pin: Option<String>,

    /// Read 6-digit pairing PIN from the named environment variable (e.g. `--pin-env PRISMLINK_PIN`).
    #[arg(long)]
    pin_env: Option<String>,

    /// Read Host fixed unattended password from the named environment variable (never pass passwords via argv).
    #[arg(long)]
    password_env: Option<String>,

    /// Optional Host catalog application ID to launch on connect (default: "desktop").
    #[arg(long, default_value = "desktop")]
    app_id: String,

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

    /// Optional local output monitor selector (`auto`, `primary`, index `0..N`, or `display:<idx>:<name>`).
    #[arg(long)]
    target_display: Option<String>,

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

fn remap_hid_for_input_settings(raw: u16, settings: &ClientSettings) -> u16 {
    // Bijective single-pass modifier remap across all 4 `(swap_cmd_ctrl, swap_opt_alt)` modes so
    // enabling either or both toggles never collapses two physical keys onto the same HID usage.
    match (settings.input.swap_cmd_ctrl, settings.input.swap_opt_alt) {
        (false, false) => raw,
        (true, false) => match raw {
            0xE0 => 0xE3, // LCtrl <-> LGui
            0xE3 => 0xE0,
            0xE4 => 0xE7, // RCtrl <-> RGui
            0xE7 => 0xE4,
            other => other,
        },
        (false, true) => match raw {
            0xE2 => 0xE3, // LAlt/Opt <-> LGui/Win
            0xE3 => 0xE2,
            0xE6 => 0xE7, // RAlt/Opt <-> RGui/Win
            0xE7 => 0xE6,
            other => other,
        },
        (true, true) => match raw {
            // Physical Cmd -> Ctrl, Physical Opt/Alt -> Win/Gui, Physical Ctrl -> Alt (3-cycle)
            0xE3 => 0xE0,
            0xE2 => 0xE3,
            0xE0 => 0xE2,
            0xE7 => 0xE4,
            0xE6 => 0xE7,
            0xE4 => 0xE6,
            other => other,
        },
    }
}

/// Fractional scroll accumulator supporting both high-resolution `v120` protocol (120 units = 1
/// wheel detent) and legacy integer-detent hosts, with direction-reversal & idle reset so
/// trackpads and high-resolution wheels never silently truncate small swipes to zero.
#[derive(Debug, Default)]
struct ScrollAccumulator {
    rem_x: f32,
    rem_y: f32,
    last_event_at: Option<Instant>,
}

impl ScrollAccumulator {
    fn reset(&mut self) {
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.last_event_at = None;
    }

    fn accumulate(
        &mut self,
        raw_x: f32,
        raw_y: f32,
        now: Instant,
        reverse: bool,
        sensitivity_percent: u32,
        high_res_v120: bool,
    ) -> Option<(i16, i16)> {
        if let Some(prev) = self.last_event_at
            && now.saturating_duration_since(prev) > Duration::from_millis(250)
        {
            self.rem_x = 0.0;
            self.rem_y = 0.0;
        }
        self.last_event_at = Some(now);

        let dir = if reverse { -1.0f32 } else { 1.0f32 };
        let sens = (sensitivity_percent.clamp(50, 300) as f32) / 100.0;
        let unit_scale = if high_res_v120 { 120.0f32 } else { 1.0f32 };

        let sx = raw_x * dir * sens * unit_scale;
        let sy = raw_y * dir * sens * unit_scale;

        if sx != 0.0 && self.rem_x != 0.0 && sx.signum() != self.rem_x.signum() {
            self.rem_x = 0.0;
        }
        if sy != 0.0 && self.rem_y != 0.0 && sy.signum() != self.rem_y.signum() {
            self.rem_y = 0.0;
        }

        let total_x = self.rem_x + sx;
        let total_y = self.rem_y + sy;
        let emit_x = total_x
            .trunc()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        let emit_y = total_y
            .trunc()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        self.rem_x = total_x - f32::from(emit_x);
        self.rem_y = total_y - f32::from(emit_y);

        if emit_x != 0 || emit_y != 0 {
            Some((emit_x, emit_y))
        } else {
            None
        }
    }
}

/// Synthesize release events for every remote key and mouse button currently held so focus loss,
/// hotkey capture, HUD open, or view-only transitions can never leave stuck inputs on the Host.
fn release_all_held_remote_inputs(
    sess: Option<&ActiveClientSession>,
    settings: &ClientSettings,
    sdl_pressed_hids: &mut HashSet<u16>,
    macos_pressed_hids: &mut HashSet<u16>,
    pressed_mouse_buttons: &mut HashSet<u8>,
) {
    if let Some(sess) = sess {
        for raw_hid in sdl_pressed_hids.drain() {
            sess.send_discrete(DiscreteEventKind::Key {
                hid_usage: remap_hid_for_input_settings(raw_hid, settings),
                pressed: false,
            });
        }
        for raw_hid in macos_pressed_hids.drain() {
            sess.send_discrete(DiscreteEventKind::Key {
                hid_usage: remap_hid_for_input_settings(raw_hid, settings),
                pressed: false,
            });
        }
        for btn in pressed_mouse_buttons.drain() {
            sess.send_discrete(DiscreteEventKind::MouseButton {
                button: btn,
                pressed: false,
            });
        }
    } else {
        sdl_pressed_hids.clear();
        macos_pressed_hids.clear();
        pressed_mouse_buttons.clear();
    }
}

fn remap_scancode_for_input_settings(sc: Scancode, settings: &ClientSettings) -> u16 {
    remap_hid_for_input_settings(sc as u16, settings)
}

/// Pure, unit-tested local OS cursor visibility policy.
///
/// All PrismLink Hosts embed the remote cursor directly in the captured video frames. Therefore,
/// when streaming with `CursorMode::RemoteGame` (default for both FPS and Office modes), the local
/// OS cursor MUST be hidden whenever input is directed to the active video canvas—including in
/// unlocked `AbsoluteDesktop` (Office) mode—so the user never sees two overlapping cursors.
/// Moving onto the HUD, letterbox margins, outside the window, losing focus, or opening any modal
/// immediately restores the local OS cursor.
#[allow(clippy::too_many_arguments)]
fn compute_want_show_cursor(
    streaming: bool,
    ui_blocks_host_input: bool,
    window_focused: bool,
    cursor_mode: CursorMode,
    mouse_captured: bool,
    abs_mouse_mode: bool,
    pointer_in_window: bool,
    pointer_over_video: bool,
    pointer_over_hud: bool,
) -> bool {
    let hide_local = streaming
        && !ui_blocks_host_input
        && window_focused
        && cursor_mode != CursorMode::DualOverlay
        && (mouse_captured
            || (abs_mouse_mode && pointer_in_window && pointer_over_video && !pointer_over_hud));
    !hide_local
}

/// Pure, unit-tested state machine governing `MouseMode::SmartHybrid` automatic Office <-> Game
/// transitions with anti-flap cooldown (250ms, preventing macOS `CGWarpMouseCursorPosition`
/// event-suppression storms and Wayland `zwp_pointer_constraints_v1` thrashing) and short
/// click-in-flight deferral (120ms so ordinary button clicks release cleanly before SDL3 toggles
/// relative mode, while genuine >120ms RMB/LMB camera-orbit drags still engage smoothly).
#[derive(Debug, Default)]
struct SmartHybridMouseState {
    remote_locked: Option<bool>,
    manual_override: Option<bool>,
    last_auto_switch_at: Option<Instant>,
    button_defer_since: Option<Instant>,
}

impl SmartHybridMouseState {
    const AUTO_SWITCH_COOLDOWN: Duration = Duration::from_millis(250);
    const CLICK_DEFER_MAX: Duration = Duration::from_millis(120);

    fn reset(&mut self) {
        self.remote_locked = None;
        self.manual_override = None;
        self.last_auto_switch_at = None;
        self.button_defer_since = None;
    }

    fn on_remote_probe(&mut self, locked: bool) {
        if self.remote_locked != Some(locked) {
            self.remote_locked = Some(locked);
            self.manual_override = None;
        }
    }

    fn on_manual_toggle(&mut self, new_captured: bool) {
        self.manual_override = Some(new_captured);
        self.button_defer_since = None;
    }

    fn desired_auto_capture(
        &mut self,
        current_desired: bool,
        now: Instant,
        any_mouse_button_held: bool,
    ) -> Option<bool> {
        let target = self.manual_override.or(self.remote_locked)?;
        if target == current_desired {
            self.button_defer_since = None;
            return None;
        }
        if self.manual_override.is_some() {
            self.button_defer_since = None;
            return Some(target);
        }
        if self
            .last_auto_switch_at
            .is_some_and(|t| now.saturating_duration_since(t) < Self::AUTO_SWITCH_COOLDOWN)
        {
            return None;
        }
        if any_mouse_button_held {
            let since = *self.button_defer_since.get_or_insert(now);
            if now.saturating_duration_since(since) < Self::CLICK_DEFER_MAX {
                return None;
            }
        }
        self.button_defer_since = None;
        self.last_auto_switch_at = Some(now);
        Some(target)
    }
}

/// Single-source-of-truth SDL3 relative mouse / mouse-grab / cursor-visibility controller.
///
/// Guarantees:
/// 1. Mutual exclusion between `window.set_mouse_grab(true)` and `SDL_SetWindowRelativeMouseMode(true)`
///    (prevents Wayland `zwp_pointer_constraints_v1` `ALREADY_CONSTRAINED` and macOS Cocoa grab lockups).
/// 2. Always checks the boolean return value of `SDL_SetWindowRelativeMouseMode` AND reconciles
///    against `SDL_GetWindowRelativeMouseMode` every frame so a rejected or compositor-revoked lock
///    NEVER desyncs `actual_relative` from OS truth and freezes input.
/// 3. Emits `egui::Event::PointerGone` on every transition so stale pre-lock hover over HUD overlays
///    never swallows Office-mode clicks.
/// 4. Filters single-frame OS cursor-recenter warp spikes (`>500px` within 35ms of entering relative mode).
#[derive(Debug, Default)]
struct SdlMouseController {
    desired_relative: bool,
    actual_relative: bool,
    last_mouse_grab: Option<bool>,
    last_show_cursor: Option<bool>,
    next_retry_at: Option<Instant>,
    last_transition_at: Option<Instant>,
}

impl SdlMouseController {
    const RETRY_BACKOFF: Duration = Duration::from_millis(150);
    const WARP_SPIKE_GUARD_WINDOW: Duration = Duration::from_millis(35);
    const WARP_SPIKE_THRESHOLD: f32 = 500.0;

    fn set_desired(&mut self, relative: bool) {
        self.desired_relative = relative;
        self.next_retry_at = None;
    }

    fn reset_all(&mut self) {
        self.desired_relative = false;
        self.actual_relative = false;
        self.last_mouse_grab = Some(false);
        self.last_show_cursor = None;
        self.next_retry_at = None;
        self.last_transition_at = None;
    }

    fn force_release(
        &mut self,
        sdl: &sdl3::Sdl,
        window: &mut sdl3::video::Window,
        egui_events: Option<&mut Vec<egui::Event>>,
        cursor_pos: Option<&mut egui::Pos2>,
    ) {
        self.desired_relative = false;
        self.next_retry_at = None;
        let _ = unsafe { sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(window.raw(), false) };
        self.actual_relative = sdl.mouse().relative_mouse_mode(window);
        window.set_mouse_grab(false);
        self.last_mouse_grab = Some(false);
        sdl.mouse().show_cursor(true);
        self.last_show_cursor = Some(true);
        self.last_transition_at = Some(Instant::now());
        if let Some(ev) = egui_events {
            ev.push(egui::Event::PointerGone);
        }
        if let Some(pos) = cursor_pos {
            *pos = egui::pos2(-1000.0, -1000.0);
        }
    }

    /// Temporarily disengage OS relative lock & grab on window focus loss while preserving
    /// `desired_relative` so returning focus cleanly re-engages without freezing the OS pointer.
    fn on_focus_lost(
        &mut self,
        sdl: &sdl3::Sdl,
        window: &mut sdl3::video::Window,
        egui_events: &mut Vec<egui::Event>,
        cursor_pos: &mut egui::Pos2,
    ) {
        self.next_retry_at = None;
        let _ = unsafe { sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(window.raw(), false) };
        self.actual_relative = sdl.mouse().relative_mouse_mode(window);
        window.set_mouse_grab(false);
        self.last_mouse_grab = Some(false);
        sdl.mouse().show_cursor(true);
        self.last_show_cursor = Some(true);
        self.last_transition_at = Some(Instant::now());
        egui_events.push(egui::Event::PointerGone);
        *cursor_pos = egui::pos2(-1000.0, -1000.0);
    }

    fn on_focus_gained(&mut self) {
        self.last_show_cursor = None;
        self.last_mouse_grab = None;
        self.next_retry_at = None;
    }

    fn show_cursor_immediately(&mut self, sdl: &sdl3::Sdl) {
        if self.last_show_cursor != Some(true) {
            sdl.mouse().show_cursor(true);
            self.last_show_cursor = Some(true);
        }
    }

    fn should_ignore_warp_spike(&self, xrel: f32, yrel: f32, now: Instant) -> bool {
        self.last_transition_at.is_some_and(|t| {
            now.saturating_duration_since(t) < Self::WARP_SPIKE_GUARD_WINDOW
                && (xrel.abs() > Self::WARP_SPIKE_THRESHOLD
                    || yrel.abs() > Self::WARP_SPIKE_THRESHOLD)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn sync(
        &mut self,
        sdl: &sdl3::Sdl,
        window: &mut sdl3::video::Window,
        allow_relative: bool,
        want_office_grab: bool,
        want_show_cursor_when_unlocked: bool,
        egui_events: &mut Vec<egui::Event>,
        cursor_pos: &mut egui::Pos2,
        now: Instant,
    ) -> bool {
        let mut transitioned = false;
        // 1. Reconcile against actual OS/SDL3 truth in case compositor revoked lock externally.
        let os_rel = sdl.mouse().relative_mouse_mode(window);
        if os_rel != self.actual_relative {
            self.actual_relative = os_rel;
            self.last_show_cursor = None;
            self.last_transition_at = Some(now);
            transitioned = true;
            egui_events.push(egui::Event::PointerGone);
            if !os_rel {
                *cursor_pos = egui::pos2(-1000.0, -1000.0);
            }
        }

        // 2. Apply relative mouse mode transition with strict mutual exclusion against mouse_grab.
        let target_rel = self.desired_relative && allow_relative;
        if target_rel != self.actual_relative {
            if target_rel {
                if self.next_retry_at.is_none_or(|t| now >= t) {
                    // Release confined pointer grab BEFORE requesting relative pointer lock!
                    if self.last_mouse_grab != Some(false) {
                        window.set_mouse_grab(false);
                        self.last_mouse_grab = Some(false);
                    }
                    let ok = unsafe {
                        sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(window.raw(), true)
                    };
                    let now_rel = sdl.mouse().relative_mouse_mode(window);
                    self.actual_relative = now_rel;
                    if ok && now_rel {
                        self.next_retry_at = None;
                        self.last_transition_at = Some(now);
                        self.last_show_cursor = None;
                        transitioned = true;
                        egui_events.push(egui::Event::PointerGone);
                    } else {
                        self.next_retry_at = Some(now + Self::RETRY_BACKOFF);
                        debug!(
                            ok,
                            now_rel,
                            "SDL_SetWindowRelativeMouseMode(true) deferred; keeping Office mode responsive"
                        );
                    }
                }
            } else {
                let _ = unsafe {
                    sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(window.raw(), false)
                };
                let now_rel = sdl.mouse().relative_mouse_mode(window);
                self.actual_relative = now_rel;
                self.next_retry_at = None;
                self.last_transition_at = Some(now);
                self.last_show_cursor = None;
                transitioned = true;
                egui_events.push(egui::Event::PointerGone);
                *cursor_pos = egui::pos2(-1000.0, -1000.0);
            }
        }

        // 3. Apply Office fullscreen cursor confinement ONLY when relative mode is confirmed OFF.
        let eff_grab = !self.actual_relative && want_office_grab;
        if self.last_mouse_grab != Some(eff_grab) {
            window.set_mouse_grab(eff_grab);
            self.last_mouse_grab = Some(eff_grab);
        }

        // 4. Apply cursor visibility ONLY when relative mode is OFF (SDL3 relative mode natively
        //    hides the cursor; avoiding redundant `SDL_HideCursor` calls prevents macOS/Wayland
        //    cursor-visibility desyncs across rapid mode switches).
        if !self.actual_relative {
            if self.last_show_cursor != Some(want_show_cursor_when_unlocked) {
                sdl.mouse().show_cursor(want_show_cursor_when_unlocked);
                self.last_show_cursor = Some(want_show_cursor_when_unlocked);
            }
        } else {
            self.last_show_cursor = None;
        }

        transitioned
    }
}

fn is_wire_button_held_in_sdl(wire_btn: u8, swap_lr: bool, ms: &sdl3::mouse::MouseState) -> bool {
    match wire_btn {
        1 => {
            if swap_lr {
                ms.right()
            } else {
                ms.left()
            }
        }
        2 => ms.middle(),
        3 => {
            if swap_lr {
                ms.left()
            } else {
                ms.right()
            }
        }
        4 => ms.x1(),
        5 => ms.x2(),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalDisplaySpec {
    index: usize,
    name: String,
    width: u32,
    height: u32,
    refresh_rate_hz: u32,
    is_primary: bool,
}

/// Pre-resolve `(width, height, fps, constant_fps)` against the selected local monitor before the
/// initial handshake so `MatchClient` and `MatchDisplay` negotiate natively at 2K/4K and monitor
/// refresh rate without booting at a stale 1080p/60fps fallback.
fn resolve_video_targets_for_display(
    settings: &ClientSettings,
    displays: &[LocalDisplaySpec],
    active_idx: usize,
    fallback_w: u32,
    fallback_h: u32,
    fallback_fps: u32,
) -> (u32, u32, u32, bool) {
    let target_disp = displays.get(active_idx).or_else(|| displays.first());
    let (w, h) = if settings.video.resolution_mode == ResolutionMode::MatchClient
        && let Some(d) = target_disp
    {
        (
            d.width.clamp(640, 7680) & !1,
            d.height.clamp(480, 4320) & !1,
        )
    } else {
        (
            fallback_w.clamp(640, 7680) & !1,
            fallback_h.clamp(480, 4320) & !1,
        )
    };
    let fps = if settings.video.fps_mode == FpsMode::MatchDisplay
        && let Some(d) = target_disp
        && d.refresh_rate_hz >= 15
    {
        d.refresh_rate_hz.clamp(15, 360)
    } else {
        fallback_fps.clamp(15, 360)
    };
    let constant_fps = settings.video.frame_rate_mode == FrameRateMode::FixedCfr;
    (w, h, fps, constant_fps)
}

/// Resolve a user monitor selector (`None` / `"auto"` / `"primary"` / `"display:<idx>:<name>"` /
/// raw index / display name substring) against the currently attached local SDL3 displays.
fn resolve_target_display_index(
    displays: &[LocalDisplaySpec],
    selector: Option<&str>,
) -> Option<usize> {
    if displays.is_empty() {
        return None;
    }
    let primary_idx = displays.iter().position(|d| d.is_primary).unwrap_or(0);
    let raw = selector.map(str::trim).unwrap_or("");
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") || raw.eq_ignore_ascii_case("primary") {
        return Some(primary_idx);
    }

    // Structured form: `display:<index>:<name>` (prefer exact name match in case monitor indices shifted)
    if let Some(rest) = raw.strip_prefix("display:") {
        let (idx_part, name_part) = match rest.split_once(':') {
            Some((i, n)) => (i.trim(), n.trim()),
            None => (rest.trim(), ""),
        };
        let parsed_idx = idx_part.parse::<usize>().ok();
        if !name_part.is_empty() {
            // If multiple identical monitors share the same name, prefer the matching index first.
            if let Some(idx) = parsed_idx
                && let Some(d) = displays.get(idx)
                && d.name.eq_ignore_ascii_case(name_part)
            {
                return Some(idx);
            }
            if let Some(pos) = displays
                .iter()
                .position(|d| d.name.eq_ignore_ascii_case(name_part))
            {
                return Some(pos);
            }
            let lower = name_part.to_ascii_lowercase();
            if let Some(pos) = displays
                .iter()
                .position(|d| d.name.to_ascii_lowercase().contains(&lower))
            {
                return Some(pos);
            }
        }
        if let Some(idx) = parsed_idx
            && idx < displays.len()
        {
            return Some(idx);
        }
        return Some(primary_idx);
    }

    if let Ok(idx) = raw.parse::<usize>() {
        if idx < displays.len() {
            return Some(idx);
        }
        return Some(primary_idx);
    }

    let lower = raw.to_ascii_lowercase();
    if let Some(pos) = displays
        .iter()
        .position(|d| d.name.eq_ignore_ascii_case(raw))
    {
        return Some(pos);
    }
    if let Some(pos) = displays
        .iter()
        .position(|d| d.name.to_ascii_lowercase().contains(&lower))
    {
        return Some(pos);
    }
    Some(primary_idx)
}

struct LocalSdlDisplay {
    display: sdl3::video::Display,
    bounds: sdl3::rect::Rect,
    usable_bounds: sdl3::rect::Rect,
    spec: LocalDisplaySpec,
}

fn enumerate_local_sdl_displays(video: &sdl3::VideoSubsystem) -> Vec<LocalSdlDisplay> {
    let primary_id = video.get_primary_display().ok().map(|d| d.to_ll());
    let Ok(raw_displays) = video.displays() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(raw_displays.len());
    for (index, display) in raw_displays.into_iter().enumerate() {
        let Ok(bounds) = display.get_bounds() else {
            continue;
        };
        let usable_bounds = display.get_usable_bounds().unwrap_or(bounds);
        let name = display
            .get_name()
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Display {}", index + 1));
        let (width, height, refresh_rate_hz) = display
            .get_mode()
            .map(|m| {
                let scale = if m.pixel_density > 0.5 {
                    m.pixel_density
                } else {
                    1.0
                };
                let hz = if m.refresh_rate > 1.0 {
                    (m.refresh_rate.round() as u32).clamp(15, 360)
                } else {
                    60
                };
                (
                    ((m.w.max(1) as f32) * scale).round() as u32,
                    ((m.h.max(1) as f32) * scale).round() as u32,
                    hz,
                )
            })
            .unwrap_or((bounds.width(), bounds.height(), 60));
        let is_primary = primary_id == Some(display.to_ll());
        out.push(LocalSdlDisplay {
            display,
            bounds,
            usable_bounds,
            spec: LocalDisplaySpec {
                index,
                name,
                width,
                height,
                refresh_rate_hz,
                is_primary,
            },
        });
    }
    out
}

fn local_displays_to_hud_items(displays: &[LocalSdlDisplay]) -> Vec<LocalDisplayHudItem> {
    displays
        .iter()
        .map(|d| LocalDisplayHudItem {
            index: d.spec.index,
            name: d.spec.name.clone(),
            width: d.spec.width,
            height: d.spec.height,
            refresh_rate_hz: d.spec.refresh_rate_hz,
            is_primary: d.spec.is_primary,
        })
        .collect()
}

/// Move `window` onto local monitor `display_idx` and apply `Windowed`, `Borderless` (desktop
/// fullscreen without exclusive mode switch), or `Fullscreen` (native display mode).
fn apply_window_display_and_mode(
    window: &mut sdl3::video::Window,
    displays: &[LocalSdlDisplay],
    display_idx: usize,
    mode: DisplayWindowMode,
) {
    let Some(target) = displays.get(display_idx).or_else(|| displays.first()) else {
        let _ = window.set_fullscreen(matches!(
            mode,
            DisplayWindowMode::Borderless | DisplayWindowMode::Fullscreen
        ));
        return;
    };
    let bounds = target.bounds;
    let usable = target.usable_bounds;

    match mode {
        DisplayWindowMode::Windowed => {
            let _ = window.set_fullscreen(false);
            let _ = window.set_display_mode(None);
            let _ = window.set_bordered(true);
            let target_w = 1280u32.min(usable.width().max(640));
            let target_h = 800u32.min(usable.height().max(480));
            let _ = window.set_size(target_w, target_h);
            let pos_x = usable.x() + ((usable.width() as i32 - target_w as i32) / 2).max(0);
            let pos_y = usable.y() + ((usable.height() as i32 - target_h as i32) / 2).max(0);
            let _ = window.set_position(WindowPos::Positioned(pos_x), WindowPos::Positioned(pos_y));
        }
        DisplayWindowMode::Borderless => {
            let _ = window.set_fullscreen(false);
            let _ = window.set_display_mode(None);
            let _ = window.set_position(
                WindowPos::Positioned(bounds.x()),
                WindowPos::Positioned(bounds.y()),
            );
            let _ = window.set_size(bounds.width().max(640), bounds.height().max(480));
            let _ = window.set_fullscreen(true);
        }
        DisplayWindowMode::Fullscreen => {
            let _ = window.set_fullscreen(false);
            let _ = window.set_position(
                WindowPos::Positioned(bounds.x()),
                WindowPos::Positioned(bounds.y()),
            );
            let native_mode = target.display.get_mode().ok();
            let _ = window.set_display_mode(native_mode);
            let _ = window.set_fullscreen(true);
        }
    }
    info!(
        display_idx = target.spec.index,
        display_name = %target.spec.name,
        mode = ?mode,
        bounds_x = bounds.x(),
        bounds_y = bounds.y(),
        bounds_w = bounds.width(),
        bounds_h = bounds.height(),
        "Applied stream window display placement & mode"
    );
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

fn send_client_os_notification(title: &str, body: &str) {
    static NOTIF_TX: std::sync::OnceLock<std::sync::mpsc::SyncSender<(String, String)>> =
        std::sync::OnceLock::new();
    let tx = NOTIF_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(String, String)>(2);
        let _ = std::thread::Builder::new()
            .name("prismlink-client-notify".into())
            .spawn(move || {
                while let Ok((title, body)) = rx.recv() {
                    #[cfg(target_os = "linux")]
                    {
                        let bin = if std::path::Path::new("/usr/bin/notify-send").exists() {
                            "/usr/bin/notify-send"
                        } else {
                            "notify-send"
                        };
                        let _ = std::process::Command::new(bin)
                            .args([
                                "-a",
                                "PrismLink",
                                "-i",
                                "com.crackrammer.prismlink",
                                "-t",
                                "5000",
                                "--",
                                &title,
                                &body,
                            ])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                    }
                    #[cfg(target_os = "macos")]
                    {
                        let esc = |s: &str| {
                            s.replace('\\', "\\\\")
                                .replace('"', "\\\"")
                                .replace(['\r', '\n'], " ")
                        };
                        let script = format!(
                            "display notification \"{}\" with title \"{}\"",
                            esc(&body),
                            esc(&title)
                        );
                        let _ = std::process::Command::new("/usr/bin/osascript")
                            .args(["-e", &script])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                    }
                    #[cfg(target_os = "windows")]
                    {
                        let ps = r#"Add-Type -AssemblyName System.Windows.Forms; $n = New-Object System.Windows.Forms.NotifyIcon; $n.Icon = [System.Drawing.SystemIcons]::Information; $n.Visible = $true; $n.ShowBalloonTip(5000, $env:PL_N_TITLE, $env:PL_N_BODY, [System.Windows.Forms.ToolTipIcon]::Info); Start-Sleep -Milliseconds 5200; $n.Dispose()"#;
                        let _ = std::process::Command::new("powershell.exe")
                            .args([
                                "-NoProfile",
                                "-NonInteractive",
                                "-WindowStyle",
                                "Hidden",
                                "-Command",
                                ps,
                            ])
                            .env("PL_N_TITLE", &title)
                            .env("PL_N_BODY", &body)
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                    }
                }
            });
        tx
    });
    let _ = tx.try_send((title.to_owned(), body.to_owned()));
}

const STREAM_WINDOW_APP_ID: &str = "com.crackrammer.prismlink.stream";

#[cfg(target_os = "windows")]
fn set_windows_stream_app_user_model_id() {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }
    let wide: Vec<u16> = STREAM_WINDOW_APP_ID
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
    }
}

#[cfg(target_os = "macos")]
fn set_macos_stream_dock_icon() {
    const STREAM_ICON_PNG_512: &[u8] = include_bytes!("../assets/stream-window-icon-512.png");
    unsafe extern "C" {
        fn prismlink_macos_set_stream_app_icon(png_bytes: *const u8, png_len: usize);
    }
    unsafe {
        prismlink_macos_set_stream_app_icon(
            STREAM_ICON_PNG_512.as_ptr(),
            STREAM_ICON_PNG_512.len(),
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn set_sdl_window_icon(window: &mut sdl3::video::Window) {
    // Distinct emerald live-stream monitor icon so remote stream windows are visually
    // unmistakable from the PrismLink control panel across Linux/Windows taskbars.
    const ICON_PNG: &[u8] = include_bytes!("../assets/stream-window-icon-128.png");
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

#[cfg(target_os = "macos")]
fn set_sdl_window_icon(_window: &mut sdl3::video::Window) {
    // macOS Dock / Cmd-Tab icon is set at crisp 512x512 Retina resolution via
    // `set_macos_stream_dock_icon()`; avoid downgrading it to 128x128 via SDL_SetWindowIcon.
}

/// Low-latency SDL3 multi-channel (`2.0`/`5.1`/`7.1`, 48kHz F32) speaker output.
struct SdlAudioPlayer {
    audio: sdl3::AudioSubsystem,
    preferred_device: String,
    stream: Option<AudioStreamOwner>,
    channels: u16,
    muted: bool,
    volume: f32,
    scratch: Vec<f32>,
}

impl SdlAudioPlayer {
    fn new(audio: sdl3::AudioSubsystem, preferred_device: String) -> Self {
        Self {
            audio,
            preferred_device,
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
        let named_stream = if !self.preferred_device.is_empty()
            && !self.preferred_device.eq_ignore_ascii_case("default")
        {
            let needle = self.preferred_device.to_ascii_lowercase();
            self.audio
                .audio_playback_device_ids()
                .ok()
                .and_then(|ids| {
                    ids.into_iter().find(|id| {
                        id.name()
                            .is_ok_and(|n| n.to_ascii_lowercase().contains(&needle))
                    })
                })
                .and_then(|id| {
                    sdl3::audio::AudioDevice::new(id, self.audio.clone())
                        .open_device_stream(Some(&spec))
                        .ok()
                })
        } else {
            None
        };
        let stream_res = match named_stream {
            Some(s) => Ok(s),
            None => self
                .audio
                .default_playback_device()
                .open_device_stream(Some(&spec)),
        };
        match stream_res {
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

    fn push_pcm(
        &mut self,
        channels: u16,
        samples: &[f32],
        aec_session: Option<&ActiveClientSession>,
    ) -> f32 {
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
            if let Some(sess) = aec_session {
                sess.feed_aec_far_end_interleaved(&self.scratch, channels);
            }
        } else if (self.volume - 1.0).abs() < 0.005 {
            let _ = stream.put_data_f32(samples);
            if let Some(sess) = aec_session {
                sess.feed_aec_far_end_interleaved(samples, channels);
            }
        } else {
            self.scratch.clear();
            self.scratch.extend_from_slice(samples);
            // Smooth 0–200% gain with C1 soft-knee limiter above ±0.85 (zero wavefolder buzz!)
            apply_soft_clip_gain(&mut self.scratch, self.volume.clamp(0.0, 2.0));
            let _ = stream.put_data_f32(&self.scratch);
            if let Some(sess) = aec_session {
                sess.feed_aec_far_end_interleaved(&self.scratch, channels);
            }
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

/// Dedicated real-time audio/mic worker (`prismlink-audio-rt`) decoupling SDL3 playback,
/// bulk microphone capture, WebRTC AEC3/NS/AGC, VAD, and Opus VOIP encoding from the
/// main SDL3/wgpu UI & presentation thread.
///
/// Safety: SDL3 explicitly documents `SDL_AudioStream` & `SDL_OpenAudioDeviceStream` APIs as
/// thread-safe, and the main thread retains an `sdl3::AudioSubsystem` keepalive dropped strictly
/// AFTER `AudioRtWorker::drop` joins this thread so `SDL_QuitSubSystem(SDL_INIT_AUDIO)` always
/// executes on the main thread.
struct SendSdlAudioPair {
    player: Option<SdlAudioPlayer>,
    mic: Option<SdlMicRecorder>,
}

// SAFETY: See `SendSdlAudioPair` doc comment above.
unsafe impl Send for SendSdlAudioPair {}

#[derive(Clone, PartialEq)]
struct AudioRtRuntimeParams {
    muted: bool,
    mute_when_unfocused: bool,
    window_focused: bool,
    volume: f32,
    voice_mode: VoiceInputMode,
    ptt_held: bool,
    voice_typing_recording: bool,
    input_gain_percent: u32,
    vad_threshold_db: i32,
}

struct AudioRtShared {
    stop: bool,
    session: Option<Arc<ActiveClientSession>>,
    session_epoch: u64,
    acked_epoch: u64,
    params: AudioRtRuntimeParams,
    desired_channels: Option<u16>,
    clear_player_req: bool,
    force_stop_mic_req: bool,
}

struct AudioRtWorker {
    shared: Arc<Mutex<AudioRtShared>>,
    wake_cv: Arc<Condvar>,
    ack_cv: Arc<Condvar>,
    mic_rms_dbfs_bits: Arc<AtomicU32>,
    asr_transcribing: Arc<AtomicBool>,
    last_session_id: Option<u64>,
    last_params: AudioRtRuntimeParams,
    join: Option<std::thread::JoinHandle<()>>,
}

impl AudioRtWorker {
    fn spawn(
        player: Option<SdlAudioPlayer>,
        mic: Option<SdlMicRecorder>,
        initial_params: AudioRtRuntimeParams,
        voice_segmenter: Arc<Mutex<VoiceSegmenter>>,
        asr_engine: Option<Arc<SubprocessLocalAsrEngine>>,
        asr_result_tx: mpsc::Sender<Result<String, String>>,
    ) -> Self {
        let shared = Arc::new(Mutex::new(AudioRtShared {
            stop: false,
            session: None,
            session_epoch: 0,
            acked_epoch: 0,
            params: initial_params.clone(),
            desired_channels: None,
            clear_player_req: false,
            force_stop_mic_req: false,
        }));
        let wake_cv = Arc::new(Condvar::new());
        let ack_cv = Arc::new(Condvar::new());
        let mic_rms_dbfs_bits = Arc::new(AtomicU32::new((-80.0f32).to_bits()));
        let asr_transcribing = Arc::new(AtomicBool::new(false));

        let shared_bg = shared.clone();
        let wake_bg = wake_cv.clone();
        let ack_bg = ack_cv.clone();
        let rms_bg = mic_rms_dbfs_bits.clone();
        let asr_flag_bg = asr_transcribing.clone();
        let audio_pair = SendSdlAudioPair { player, mic };

        let join = std::thread::Builder::new()
            .name("prismlink-audio-rt".into())
            .spawn(move || {
                // Force whole-struct capture of `SendSdlAudioPair` (disjoint field capture would
                // otherwise capture the inner `!Send` SDL3 handles directly).
                let mut audio_pair = audio_pair;
                let mut mic_pcm_scratch: Vec<f32> = Vec::with_capacity(4096);
                let mut vad_detector =
                    VoiceActivityDetector::new(initial_params.vad_threshold_db as f32);
                let mut last_vad_db = initial_params.vad_threshold_db;
                let mut voice_was_transmitting = false;
                let mut ptt_released_at: Option<Instant> = None;

                loop {
                    let (
                        sess,
                        params,
                        desired_ch,
                        clear_player,
                        force_stop_mic,
                        epoch,
                        should_stop,
                    ) = {
                        let mut st = shared_bg.lock().unwrap();
                        if st.session.is_none()
                            && !st.stop
                            && !st.clear_player_req
                            && !st.force_stop_mic_req
                            && st.desired_channels.is_none()
                            && st.acked_epoch == st.session_epoch
                        {
                            drop(st);
                            if let Some(mic) = &mut audio_pair.mic {
                                mic.pause_and_clear();
                            }
                            rms_bg.store((-80.0f32).to_bits(), Ordering::Relaxed);
                            let mut st = shared_bg.lock().unwrap();
                            if st.session.is_none()
                                && !st.stop
                                && st.acked_epoch == st.session_epoch
                            {
                                let _ = wake_bg.wait_timeout(st, Duration::from_millis(50));
                                continue;
                            }
                            let clear = std::mem::take(&mut st.clear_player_req);
                            let fmic = std::mem::take(&mut st.force_stop_mic_req);
                            let dch = st.desired_channels.take();
                            (
                                st.session.clone(),
                                st.params.clone(),
                                dch,
                                clear,
                                fmic,
                                st.session_epoch,
                                st.stop,
                            )
                        } else {
                            let clear = std::mem::take(&mut st.clear_player_req);
                            let fmic = std::mem::take(&mut st.force_stop_mic_req);
                            let dch = st.desired_channels.take();
                            (
                                st.session.clone(),
                                st.params.clone(),
                                dch,
                                clear,
                                fmic,
                                st.session_epoch,
                                st.stop,
                            )
                        }
                    };

                    if clear_player && let Some(player) = &mut audio_pair.player {
                        player.clear();
                    }
                    if let Some(ch) = desired_ch
                        && let Some(player) = &mut audio_pair.player
                    {
                        player.ensure_channels(ch);
                    }
                    if force_stop_mic && let Some(mic) = &mut audio_pair.mic {
                        mic.pause_and_clear();
                        voice_was_transmitting = false;
                        vad_detector.reset();
                        rms_bg.store((-80.0f32).to_bits(), Ordering::Relaxed);
                    }
                    if sess.is_none() {
                        if let Some(mic) = &mut audio_pair.mic {
                            mic.pause_and_clear();
                        }
                        voice_was_transmitting = false;
                        ptt_released_at = None;
                        vad_detector.reset();
                        rms_bg.store((-80.0f32).to_bits(), Ordering::Relaxed);
                    }
                    {
                        let mut st = shared_bg.lock().unwrap();
                        if st.acked_epoch < epoch {
                            st.acked_epoch = epoch;
                            ack_bg.notify_all();
                        }
                    }
                    if should_stop {
                        break;
                    }
                    let Some(sess) = sess else {
                        continue;
                    };

                    if params.vad_threshold_db != last_vad_db {
                        vad_detector = VoiceActivityDetector::new(params.vad_threshold_db as f32);
                        last_vad_db = params.vad_threshold_db;
                    }

                    let ptt_grace_active = if params.voice_mode == VoiceInputMode::PushToTalk {
                        if params.ptt_held {
                            ptt_released_at = None;
                            true
                        } else if voice_was_transmitting {
                            ptt_released_at = Some(Instant::now());
                            true
                        } else {
                            ptt_released_at
                                .is_some_and(|t| t.elapsed() < Duration::from_millis(800))
                        }
                    } else {
                        ptt_released_at = None;
                        false
                    };
                    let need_mic_hw = params.voice_typing_recording
                        || match params.voice_mode {
                            VoiceInputMode::Muted => false,
                            VoiceInputMode::PushToTalk => ptt_grace_active,
                            VoiceInputMode::Vad | VoiceInputMode::OpenMic => true,
                        };

                    // 1. Event-driven downlink audio receive (blocks in crossbeam until PCM arrives
                    //    or short 5-10ms mic cadence tick — zero spin, immune to UI/GPU stalls!).
                    let wait_ms = if need_mic_hw { 5 } else { 10 };
                    let first_pcm = sess
                        .audio_rx
                        .recv_timeout(Duration::from_millis(wait_ms))
                        .ok();
                    if let Some(player) = &mut audio_pair.player {
                        sess.set_external_aec_reference(true);
                        player.muted =
                            params.muted || (params.mute_when_unfocused && !params.window_focused);
                        player.volume = params.volume;
                        let mut last_buf_ms = None;
                        if let Some(pcm) = first_pcm {
                            last_buf_ms =
                                Some(player.push_pcm(pcm.channels, &pcm.samples, Some(&sess)));
                            while let Ok(pcm) = sess.audio_rx.try_recv() {
                                last_buf_ms =
                                    Some(player.push_pcm(pcm.channels, &pcm.samples, Some(&sess)));
                            }
                        }
                        if let Some(buf_ms) = last_buf_ms {
                            sess.telemetry.write().unwrap().waterfall.audio_buffer_ms = buf_ms;
                            sess.set_aec_delay_ms((buf_ms.round() as i32) + 30);
                        }
                    }

                    // 2. Full-duplex virtual mic capture (bulk Read + as_chunks::<4>() + immediate drop)
                    let mic_gain = (params.input_gain_percent as f32 / 100.0).clamp(0.0, 2.0);
                    if let Some(mic) = &mut audio_pair.mic {
                        if need_mic_hw {
                            if mic.ensure_started() {
                                sess.set_voice_tx_active(true);
                                mic.drain_mono_48k(&mut mic_pcm_scratch);
                                if !mic_pcm_scratch.is_empty() {
                                    let clean_frames =
                                        sess.process_mic_dsp_48k_mono(&mic_pcm_scratch);
                                    for mut frame in clean_frames {
                                        if params.voice_typing_recording {
                                            if (mic_gain - 1.0).abs() > 0.01 {
                                                apply_soft_clip_gain(&mut frame, mic_gain);
                                            }
                                            rms_bg.store(
                                                compute_rms_dbfs(&frame).to_bits(),
                                                Ordering::Relaxed,
                                            );
                                            let utt_opt =
                                                voice_segmenter.lock().unwrap().push_48k(&frame);
                                            if let Some(utt_16k) = utt_opt
                                                && let Some(engine) = &asr_engine
                                            {
                                                let eng = Arc::clone(engine);
                                                let tx = asr_result_tx.clone();
                                                asr_flag_bg.store(true, Ordering::Release);
                                                std::thread::spawn(move || {
                                                    let _ =
                                                        tx.send(eng.transcribe_16k_mono(&utt_16k));
                                                });
                                            }
                                        } else {
                                            let want_tx = match params.voice_mode {
                                                VoiceInputMode::Muted => false,
                                                VoiceInputMode::PushToTalk => params.ptt_held,
                                                VoiceInputMode::Vad => {
                                                    vad_detector.evaluate(&frame)
                                                }
                                                VoiceInputMode::OpenMic => true,
                                            };
                                            if (mic_gain - 1.0).abs() > 0.01 {
                                                apply_soft_clip_gain(&mut frame, mic_gain);
                                            }
                                            rms_bg.store(
                                                compute_rms_dbfs(&frame).to_bits(),
                                                Ordering::Relaxed,
                                            );
                                            if want_tx {
                                                sess.send_clean_voice_frame_48k_mono(&frame, true);
                                                voice_was_transmitting = true;
                                            } else if voice_was_transmitting {
                                                let fade_len = 240usize.min(frame.len());
                                                for (i, s) in frame.iter_mut().enumerate() {
                                                    if i < fade_len {
                                                        *s *= 1.0
                                                            - ((i + 1) as f32 / fade_len as f32);
                                                    } else {
                                                        *s = 0.0;
                                                    }
                                                }
                                                sess.send_clean_voice_frame_48k_mono(&frame, true);
                                                voice_was_transmitting = false;
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            sess.set_voice_tx_active(false);
                            vad_detector.reset();
                            voice_was_transmitting = false;
                            mic.pause_and_clear();
                            rms_bg.store((-80.0f32).to_bits(), Ordering::Relaxed);
                        }
                    }
                }
                if let Some(mic) = &mut audio_pair.mic {
                    mic.pause_and_clear();
                }
                if let Some(player) = &mut audio_pair.player {
                    player.clear();
                }
            })
            .ok();

        Self {
            shared,
            wake_cv,
            ack_cv,
            mic_rms_dbfs_bits,
            asr_transcribing,
            last_session_id: None,
            last_params: initial_params,
            join,
        }
    }

    fn sync_state(
        &mut self,
        session: Option<&Arc<ActiveClientSession>>,
        params: AudioRtRuntimeParams,
    ) {
        let sess_id = session.map(|s| s.session_id);
        if sess_id == self.last_session_id && params == self.last_params {
            return;
        }
        self.last_session_id = sess_id;
        self.last_params = params.clone();
        let mut st = self.shared.lock().unwrap();
        st.session = session.cloned();
        st.params = params;
        self.wake_cv.notify_one();
    }

    fn ensure_channels(&mut self, channels: u16) {
        let mut st = self.shared.lock().unwrap();
        st.desired_channels = Some(channels);
        self.wake_cv.notify_one();
    }

    fn force_stop_mic(&mut self) {
        let mut st = self.shared.lock().unwrap();
        st.force_stop_mic_req = true;
        self.wake_cv.notify_one();
    }

    /// Synchronously detach the session, clear playback buffers, and drop the SDL3 mic stream
    /// so macOS immediately releases microphone hardware before disconnect returns.
    fn clear_and_stop_mic_sync(&mut self) {
        self.last_session_id = None;
        let mut st = self.shared.lock().unwrap();
        st.session = None;
        st.clear_player_req = true;
        st.force_stop_mic_req = true;
        st.session_epoch = st.session_epoch.wrapping_add(1);
        let target = st.session_epoch;
        self.wake_cv.notify_all();
        let _ = self
            .ack_cv
            .wait_timeout_while(st, Duration::from_millis(120), |s| s.acked_epoch < target);
    }

    fn mic_rms_dbfs(&self) -> f32 {
        f32::from_bits(self.mic_rms_dbfs_bits.load(Ordering::Relaxed))
    }

    fn take_asr_transcribing(&self) -> bool {
        self.asr_transcribing.swap(false, Ordering::AcqRel)
    }
}

impl Drop for AudioRtWorker {
    fn drop(&mut self) {
        {
            let mut st = self.shared.lock().unwrap();
            st.stop = true;
            st.session = None;
            self.wake_cv.notify_all();
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Lazy-initialized SDL3 48 kHz mono F32 microphone capture for full-duplex Virtual Mic & Local ASR.
/// Fully releases the OS recording stream on pause/mute so macOS extinguishes its orange mic badge!
struct SdlMicRecorder {
    audio: sdl3::AudioSubsystem,
    preferred_device: String,
    stream: Option<AudioStreamOwner>,
    active: bool,
    byte_scratch: Vec<u8>,
    retry_gate: MicRetryGate,
}

impl SdlMicRecorder {
    fn new(audio: sdl3::AudioSubsystem, preferred_device: String) -> Self {
        Self {
            audio,
            preferred_device,
            stream: None,
            active: false,
            byte_scratch: vec![0u8; 1920 * 4],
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
        let named_stream = if !self.preferred_device.is_empty()
            && !self.preferred_device.eq_ignore_ascii_case("default")
        {
            let needle = self.preferred_device.to_ascii_lowercase();
            self.audio
                .audio_recording_device_ids()
                .ok()
                .and_then(|ids| {
                    ids.into_iter().find(|id| {
                        id.name()
                            .is_ok_and(|n| n.to_ascii_lowercase().contains(&needle))
                    })
                })
                .and_then(|id| {
                    sdl3::audio::AudioDevice::new(id, self.audio.clone())
                        .open_device_stream(Some(&spec))
                        .ok()
                })
        } else {
            None
        };
        let stream_res = match named_stream {
            Some(s) => Ok(s),
            None => self
                .audio
                .default_recording_device()
                .open_device_stream(Some(&spec)),
        };
        match stream_res {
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

    /// Completely closes and drops the underlying SDL3 recording `AudioStreamOwner` so macOS
    /// CoreAudio immediately releases the microphone and clears the orange Control Center indicator.
    fn pause_and_clear(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.pause();
            let _ = stream.clear();
            drop(stream);
            info!("SDL3 microphone capture stream closed and hardware released");
        }
        self.active = false;
    }

    /// Bulk-drain 48 kHz mono `f32` samples via a single `std::io::Read::read` syscall instead of
    /// per-sample `read_f32_samples()` (which acquires SDL's audio mutex 48,000 times/sec!).
    fn drain_mono_48k(&mut self, out: &mut Vec<f32>) {
        use std::io::Read;
        out.clear();
        let Some(stream) = &mut self.stream else {
            return;
        };
        loop {
            let avail = stream.available_bytes().unwrap_or(0);
            if avail < 4 {
                break;
            }
            let want_bytes = ((avail as usize) & !3usize).min(self.byte_scratch.len());
            if want_bytes < 4 {
                break;
            }
            match stream.read(&mut self.byte_scratch[..want_bytes]) {
                Ok(n) if n >= 4 => {
                    for chunk in self.byte_scratch[..n].as_chunks::<4>().0 {
                        out.push(f32::from_ne_bytes(*chunk));
                    }
                }
                _ => break,
            }
            if out.len() >= 9600 {
                break;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_clipboard_types() -> Option<Vec<String>> {
    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let out = if is_wayland {
        std::process::Command::new("wl-paste")
            .arg("--list-types")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?
    } else {
        std::process::Command::new("xclip")
            .args(["-o", "-selection", "clipboard", "-t", "TARGETS"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?
    };
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn platform_clipboard_is_sensitive() -> bool {
    let Some(types) = linux_clipboard_types() else {
        return false;
    };
    prismlink_media_common::is_sensitive_clipboard_metadata(
        &prismlink_media_common::ClipboardOsMetadata {
            format_names: types,
            ..Default::default()
        },
    )
}

#[cfg(target_os = "linux")]
fn linux_wl_paste_has_png() -> bool {
    let Some(types) = linux_clipboard_types() else {
        return false;
    };
    if prismlink_media_common::is_sensitive_clipboard_metadata(
        &prismlink_media_common::ClipboardOsMetadata {
            format_names: types.clone(),
            ..Default::default()
        },
    ) {
        return false;
    }
    types.iter().any(|t| t == "image/png")
}

#[cfg(target_os = "linux")]
fn linux_wl_paste_png(max_bytes: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    if platform_clipboard_is_sensitive() {
        return None;
    }
    let mut child = std::process::Command::new("wl-paste")
        .args(["--no-newline", "--type", "image/png"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let _ = stdout.take((max_bytes + 1) as u64).read_to_end(&mut buf);
    let _ = child.wait();
    if buf.len() > max_bytes || buf.len() < 8 || !buf.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    Some(buf)
}

#[cfg(target_os = "linux")]
fn linux_wl_copy_png(png_bytes: &[u8]) -> bool {
    use std::io::Write;
    let Ok(mut child) = std::process::Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(png_bytes);
    }
    // `wl-copy` forks to serve Wayland selections until replaced; reap only the parent stub.
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn platform_clipboard_has_png() -> bool {
    linux_wl_paste_has_png()
}

#[cfg(target_os = "linux")]
fn platform_clipboard_paste_png(max_bytes: usize) -> Option<Vec<u8>> {
    linux_wl_paste_png(max_bytes)
}

#[cfg(target_os = "linux")]
fn platform_clipboard_copy_png(png_bytes: &[u8]) -> bool {
    linux_wl_copy_png(png_bytes)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn private_clipboard_temp_file(prefix: &str) -> Option<std::path::PathBuf> {
    let dir = prismlink_client_core::default_client_config_dir().join("clip-tmp");
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    for _ in 0..8 {
        let candidate = dir.join(format!(
            "{prefix}-{}-{:016x}.png",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if opts.open(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn platform_clipboard_is_sensitive() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = "Add-Type -AssemblyName System.Windows.Forms; \
        $d = [System.Windows.Forms.Clipboard]::GetDataObject(); \
        if ($d -ne $null) { $d.GetFormats() -join \"`n\" }";
    let Ok(o) = std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return false;
    };
    if !o.status.success() {
        return false;
    }
    let format_names: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    prismlink_media_common::is_sensitive_clipboard_metadata(
        &prismlink_media_common::ClipboardOsMetadata {
            format_names,
            ..Default::default()
        },
    )
}

#[cfg(target_os = "windows")]
fn platform_clipboard_has_png() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if platform_clipboard_is_sensitive() {
        return false;
    }
    std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; if ([System.Windows.Forms.Clipboard]::ContainsImage()) { '1' }",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "1")
}

#[cfg(target_os = "windows")]
fn platform_clipboard_paste_png(max_bytes: usize) -> Option<Vec<u8>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if platform_clipboard_is_sensitive() {
        return None;
    }
    let tmp = private_clipboard_temp_file("clip-in")?;
    let path_str = tmp.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
         $img = [System.Windows.Forms.Clipboard]::GetImage(); \
         if ($img -ne $null) {{ $img.Save('{path_str}', [System.Drawing.Imaging.ImageFormat]::Png); $img.Dispose() }}"
    );
    let ok = std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let data = if ok { std::fs::read(&tmp).ok() } else { None };
    let _ = std::fs::remove_file(&tmp);
    data.filter(|buf| {
        buf.len() <= max_bytes && buf.len() >= 8 && buf.starts_with(b"\x89PNG\r\n\x1a\n")
    })
}

#[cfg(target_os = "windows")]
fn platform_clipboard_copy_png(png_bytes: &[u8]) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(tmp) = private_clipboard_temp_file("clip-out") else {
        return false;
    };
    if std::fs::write(&tmp, png_bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    let path_str = tmp.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
         $img = [System.Drawing.Image]::FromFile('{path_str}'); \
         try {{ [System.Windows.Forms.Clipboard]::SetImage($img) }} finally {{ $img.Dispose() }}"
    );
    let ok = std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&tmp);
    ok
}

#[cfg(target_os = "macos")]
fn platform_clipboard_is_sensitive() -> bool {
    let script = "ObjC.import('AppKit'); \
        const pb = $.NSPasteboard.generalPasteboard; \
        const types = pb.types; \
        const out = []; \
        if (types) { \
            const n = types.count; \
            for (let i = 0; i < n; i++) { out.push(ObjC.unwrap(types.objectAtIndex(i))); } \
        } \
        out.join('\\n');";
    let Ok(o) = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return false;
    };
    if !o.status.success() {
        return false;
    }
    let format_names: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    prismlink_media_common::is_sensitive_clipboard_metadata(
        &prismlink_media_common::ClipboardOsMetadata {
            format_names,
            ..Default::default()
        },
    )
}

#[cfg(target_os = "macos")]
fn platform_clipboard_has_png() -> bool {
    if platform_clipboard_is_sensitive() {
        return false;
    }
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "clipboard info"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("PNGf"))
}

#[cfg(target_os = "macos")]
fn platform_clipboard_paste_png(max_bytes: usize) -> Option<Vec<u8>> {
    if platform_clipboard_is_sensitive() {
        return None;
    }
    let tmp = private_clipboard_temp_file("clip-in")?;
    let path_str = tmp.to_string_lossy().replace('"', "\\\"");
    let script = format!(
        "try\nset d to the clipboard as «class PNGf»\nset f to open for access POSIX file \"{path_str}\" with write permission\nset eof f to 0\nwrite d to f\nclose access f\nend try"
    );
    let ok = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let data = if ok { std::fs::read(&tmp).ok() } else { None };
    let _ = std::fs::remove_file(&tmp);
    data.filter(|buf| {
        buf.len() <= max_bytes && buf.len() >= 8 && buf.starts_with(b"\x89PNG\r\n\x1a\n")
    })
}

#[cfg(target_os = "macos")]
fn platform_clipboard_copy_png(png_bytes: &[u8]) -> bool {
    let Some(tmp) = private_clipboard_temp_file("clip-out") else {
        return false;
    };
    if std::fs::write(&tmp, png_bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    let path_str = tmp.to_string_lossy().replace('"', "\\\"");
    let script = format!("set the clipboard to (read (POSIX file \"{path_str}\") as «class PNGf»)");
    let ok = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&tmp);
    ok
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn platform_clipboard_is_sensitive() -> bool {
    false
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn platform_clipboard_has_png() -> bool {
    false
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn platform_clipboard_paste_png(_max_bytes: usize) -> Option<Vec<u8>> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn platform_clipboard_copy_png(_png_bytes: &[u8]) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn platform_clipboard_paste_text_timeout(
    max_bytes: usize,
    timeout: Duration,
) -> (Option<Vec<u8>>, bool) {
    use std::io::Read;
    if platform_clipboard_is_sensitive() {
        return (None, false);
    }
    let Ok(mut child) = std::process::Command::new("/usr/bin/pbpaste")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return (None, false);
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return (None, false);
    };
    // Drain stdout concurrently so large (>64KB) text payloads never deadlock the OS pipe buffer
    // while still enforcing a hard 1.5s timeout against Universal Clipboard / Handoff stalls.
    let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
    let limit = max_bytes.saturating_add(1) as u64;
    if std::thread::Builder::new()
        .name("prismlink-pbpaste-rd".into())
        .spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.take(limit).read_to_end(&mut out);
            let _ = tx.send(out);
        })
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return (None, false);
    }
    match rx.recv_timeout(timeout) {
        Ok(out) => {
            let ok = child.wait().is_ok_and(|s| s.success());
            if !ok || out.is_empty() || out.len() > max_bytes {
                (None, false)
            } else {
                (Some(out), false)
            }
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            (None, true)
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn platform_clipboard_paste_text_timeout(
    _max_bytes: usize,
    _timeout: Duration,
) -> (Option<Vec<u8>>, bool) {
    (None, false)
}

enum PngClipCmd {
    Poll { max_bytes: usize },
    PollText { max_bytes: usize },
    Write { png: Vec<u8> },
}

enum PngClipResult {
    Polled(Vec<u8>),
    PolledText {
        bytes: Option<Vec<u8>>,
        stalled: bool,
    },
    Written {
        ok: bool,
        len: usize,
    },
}

/// Bidirectional SHA-256 anti-loop lazy-fetch clipboard bridge between SDL3/OS and `ActiveClientSession`.
/// Supports UTF-8 text (`text/plain;charset=utf-8`) and PNG images (`image/png`).
fn query_local_daemon_clipboard_v2_peers() -> std::collections::HashSet<String> {
    use std::io::{BufRead, BufReader, Write};
    let mut out = std::collections::HashSet::new();
    let timeout = Duration::from_secs(1);
    let resp_line: Option<String> = {
        #[cfg(unix)]
        {
            let path = if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
                && !dir.is_empty()
            {
                PathBuf::from(dir).join("prismlink-daemon.sock")
            } else if let Some(home) = std::env::var_os("HOME")
                && !home.is_empty()
            {
                PathBuf::from(home)
                    .join(".cache")
                    .join("prismlink")
                    .join("daemon.sock")
            } else {
                let uid = unsafe { libc::geteuid() };
                std::env::temp_dir()
                    .join(format!("prismlink-{uid}"))
                    .join("daemon.sock")
            };
            std::os::unix::net::UnixStream::connect(&path)
                .ok()
                .and_then(|mut stream| {
                    let _ = stream.set_read_timeout(Some(timeout));
                    let _ = stream.set_write_timeout(Some(timeout));
                    stream
                        .write_all(b"{\"cmd\":\"list_paired_devices\"}\n")
                        .ok()?;
                    let _ = stream.flush();
                    let mut line = String::new();
                    BufReader::new(stream).read_line(&mut line).ok()?;
                    Some(line)
                })
        }
        #[cfg(not(unix))]
        {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let path = base.join("PrismLink").join("daemon-ipc.json");
            std::fs::read_to_string(&path).ok().and_then(|raw| {
                let meta: serde_json::Value = serde_json::from_str(&raw).ok()?;
                let addr = meta["addr"].as_str()?;
                let token = meta["token"].as_str()?;
                let mut stream = std::net::TcpStream::connect(addr).ok()?;
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                let payload = format!("{token}\n{{\"cmd\":\"list_paired_devices\"}}\n");
                stream.write_all(payload.as_bytes()).ok()?;
                let _ = stream.flush();
                let mut line = String::new();
                BufReader::new(stream).read_line(&mut line).ok()?;
                Some(line)
            })
        }
    };
    let Some(line) = resp_line else {
        return out;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return out;
    };
    if val.get("status").and_then(|s| s.as_str()) != Some("ok") {
        return out;
    }
    if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
        for row in arr {
            let connected = row
                .get("connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let rec = row.get("record");
            let revoked = rec
                .and_then(|r| r.get("revoked"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let allow_clip = rec
                .and_then(|r| r.get("acl"))
                .and_then(|a| a.get("allow_clipboard"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let blocked = rec
                .and_then(|r| r.get("acl"))
                .and_then(|a| a.get("rules"))
                .and_then(|r| r.get("block.clipboard"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if connected
                && !revoked
                && allow_clip
                && !blocked
                && let Some(id) = rec
                    .and_then(|r| r.get("device_id"))
                    .and_then(|v| v.as_str())
            {
                out.insert(id.to_owned());
            }
        }
    }
    out
}

struct ClientClipboardBridge {
    enabled: bool,
    direction: ClipboardDirection,
    sync_images: bool,
    max_item_bytes: usize,
    last_local_hash: Option<[u8; 32]>,
    cached_local_utf8: Vec<u8>,
    cached_local_png: Vec<u8>,
    last_poll: Option<Instant>,
    last_png_poll: Option<Instant>,
    os_clipboard_dirty: bool,
    text_clipboard_dirty: bool,
    png_cmd_tx: crossbeam_channel::Sender<PngClipCmd>,
    png_res_rx: crossbeam_channel::Receiver<PngClipResult>,
    png_poll_inflight: bool,
    text_poll_inflight: bool,
    status: String,
    v2_active_peers: Arc<RwLock<std::collections::HashSet<String>>>,
}

impl ClientClipboardBridge {
    fn new() -> Self {
        let (png_cmd_tx, cmd_rx) = crossbeam_channel::bounded::<PngClipCmd>(8);
        let (res_tx, png_res_rx) = crossbeam_channel::bounded::<PngClipResult>(8);
        let v2_active_peers = Arc::new(RwLock::new(std::collections::HashSet::<String>::new()));
        let v2_bg = Arc::downgrade(&v2_active_peers);
        let _ = std::thread::Builder::new()
            .name("prismlink-clip-v2-probe".into())
            .spawn(move || {
                while let Some(slot) = v2_bg.upgrade() {
                    let active = query_local_daemon_clipboard_v2_peers();
                    if let Ok(mut guard) = slot.write() {
                        *guard = active;
                    }
                    drop(slot);
                    std::thread::sleep(Duration::from_secs(4));
                }
            });
        let _ = std::thread::Builder::new()
            .name("prismlink-clip-worker".into())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        PngClipCmd::Poll { max_bytes } => {
                            let bytes = if platform_clipboard_has_png() {
                                platform_clipboard_paste_png(max_bytes).unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let _ = res_tx.try_send(PngClipResult::Polled(bytes));
                        }
                        PngClipCmd::PollText { max_bytes } => {
                            let (bytes, stalled) = platform_clipboard_paste_text_timeout(
                                max_bytes,
                                Duration::from_millis(1500),
                            );
                            let _ = res_tx.try_send(PngClipResult::PolledText { bytes, stalled });
                        }
                        PngClipCmd::Write { png } => {
                            let len = png.len();
                            let ok = platform_clipboard_copy_png(&png);
                            let _ = res_tx.try_send(PngClipResult::Written { ok, len });
                        }
                    }
                }
            });
        Self {
            enabled: true,
            direction: ClipboardDirection::Bidirectional,
            sync_images: true,
            max_item_bytes: 32 * 1024 * 1024,
            last_local_hash: None,
            cached_local_utf8: Vec::new(),
            cached_local_png: Vec::new(),
            last_poll: None,
            last_png_poll: None,
            os_clipboard_dirty: true,
            text_clipboard_dirty: true,
            png_cmd_tx,
            png_res_rx,
            png_poll_inflight: false,
            text_poll_inflight: false,
            status: "Idle (Lazy)".to_owned(),
            v2_active_peers,
        }
    }

    fn is_peer_handled_by_v2(&self, host_id: &prismlink_protocol::NodeId) -> bool {
        self.v2_active_peers
            .read()
            .map(|s| s.contains(&host_id.to_string()))
            .unwrap_or(false)
    }

    fn apply_settings(&mut self, cfg: &prismlink_client_core::ClientClipboardSettings) {
        self.enabled = cfg.enabled;
        self.direction = cfg.direction;
        self.sync_images = cfg.sync_images;
        self.max_item_bytes = (cfg.max_item_mb.clamp(1, 256) as usize) * 1024 * 1024;
    }

    fn notify_os_clipboard_changed(&mut self) {
        self.os_clipboard_dirty = true;
        self.text_clipboard_dirty = true;
    }

    fn reset(&mut self) {
        self.last_local_hash = None;
        self.cached_local_utf8.clear();
        self.cached_local_png.clear();
        self.last_poll = None;
        self.last_png_poll = None;
        self.os_clipboard_dirty = true;
        self.text_clipboard_dirty = true;
        self.png_poll_inflight = false;
        self.text_poll_inflight = false;
        while self.png_res_rx.try_recv().is_ok() {}
        self.status = "Idle (Lazy)".to_owned();
    }

    fn offer_local_utf8(&mut self, bytes: Vec<u8>, sess: &ActiveClientSession) -> bool {
        if bytes.is_empty() || bytes.len() > self.max_item_bytes {
            return false;
        }
        if let Ok(text) = std::str::from_utf8(&bytes)
            && prismlink_media_common::is_sensitive_prismlink_payload(text)
        {
            return false;
        }
        if bytes.as_slice() == self.cached_local_utf8.as_slice() {
            return false;
        }
        let hash = sha256_bytes(&bytes);
        if self.last_local_hash == Some(hash) {
            return false;
        }
        let byte_size = bytes.len() as u64;
        self.last_local_hash = Some(hash);
        self.cached_local_utf8 = bytes;
        if sess.offer_local_clipboard(
            hash,
            vec![ClipboardFormatMeta {
                mime_type: "text/plain;charset=utf-8".to_owned(),
                byte_len: byte_size,
            }],
        ) {
            self.status = format!("Offered {byte_size}B");
            return true;
        }
        false
    }

    fn poll_and_sync(&mut self, video: &sdl3::VideoSubsystem, sess: &ActiveClientSession) {
        let allow_h2c = self.direction != ClipboardDirection::ClientToHost;
        let allow_c2h = self.direction != ClipboardDirection::HostToClient;

        // Always drain background OS clipboard worker results so inflight flags stay accurate
        while let Ok(res) = self.png_res_rx.try_recv() {
            match res {
                PngClipResult::Polled(png_bytes) => {
                    self.png_poll_inflight = false;
                    if self.enabled
                        && allow_c2h
                        && self.sync_images
                        && !png_bytes.is_empty()
                        && png_bytes.len() <= self.max_item_bytes
                        && png_bytes != self.cached_local_png
                    {
                        let hash = sha256_bytes(&png_bytes);
                        if self.last_local_hash != Some(hash) {
                            let byte_size = png_bytes.len() as u64;
                            self.last_local_hash = Some(hash);
                            self.cached_local_png = png_bytes;
                            if sess.offer_local_clipboard(
                                hash,
                                vec![ClipboardFormatMeta {
                                    mime_type: "image/png".to_owned(),
                                    byte_len: byte_size,
                                }],
                            ) {
                                self.status = format!("Offered PNG {byte_size}B");
                            }
                        }
                    }
                }
                PngClipResult::PolledText { bytes, stalled } => {
                    self.text_poll_inflight = false;
                    if stalled {
                        let mut tel = sess.telemetry.write().unwrap();
                        tel.clipboard_stalls = tel.clipboard_stalls.saturating_add(1);
                        self.status = "Clipboard busy (skipped)".to_owned();
                    } else if self.enabled
                        && allow_c2h
                        && let Some(text_bytes) = bytes
                    {
                        let _ = self.offer_local_utf8(text_bytes, sess);
                    }
                }
                PngClipResult::Written { ok, len } => {
                    self.status = if ok {
                        format!("Synced PNG {len}B from Host")
                    } else {
                        format!("Received PNG {len}B (OS tool missing)")
                    };
                }
            }
        }

        if !self.enabled {
            return;
        }
        if self.is_peer_handled_by_v2(&sess.host_id) {
            while sess.clipboard_rx.try_recv().is_ok() {}
            self.status = "Unified Sync (V2)".to_owned();
            return;
        }
        let auto_pull_limit = (self.max_item_bytes as u64).min(2 * 1024 * 1024);
        let auto_pull_png_limit = (self.max_item_bytes as u64).min(16 * 1024 * 1024);
        // 1. Drain clipboard protocol events from Host
        while let Ok(ev) = sess.clipboard_rx.try_recv() {
            match ev {
                ClientClipboardEvent::RemoteOffer(meta) => {
                    if !allow_h2c {
                        continue;
                    }
                    let png_fmt = self
                        .sync_images
                        .then(|| meta.formats.iter().find(|f| f.mime_type == "image/png"))
                        .flatten();
                    let text_fmt = meta.formats.iter().find(|f| {
                        f.mime_type == "text/plain;charset=utf-8" || f.mime_type == "text/plain"
                    });
                    if let Some(fmt) = png_fmt
                        && fmt.byte_len <= auto_pull_png_limit
                    {
                        sess.request_remote_clipboard_mime(meta.offer_id, "image/png".to_owned());
                        self.status = format!("Pulling PNG {}B...", fmt.byte_len);
                    } else if let Some(fmt) = text_fmt {
                        if fmt.byte_len <= auto_pull_limit {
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
                    max_bytes,
                } => {
                    if !allow_c2h {
                        continue;
                    }
                    let cap = (self.max_item_bytes as u64).min(max_bytes.max(1)) as usize;
                    if mime_type == "image/png" {
                        if self.sync_images
                            && !self.cached_local_png.is_empty()
                            && self.cached_local_png.len() <= cap
                        {
                            let data = Bytes::from(self.cached_local_png.clone());
                            let sz = data.len();
                            sess.send_local_clipboard_data(offer_id, mime_type, data);
                            self.status = format!("Sent PNG {sz}B to Host");
                        }
                    } else if self.cached_local_utf8.len() <= cap {
                        let data = Bytes::from(self.cached_local_utf8.clone());
                        let sz = data.len();
                        sess.send_local_clipboard_data(offer_id, mime_type, data);
                        self.status = format!("Sent {sz}B to Host");
                    }
                }
                ClientClipboardEvent::RemoteFetchCompleted {
                    mime_type, data, ..
                } => {
                    if !allow_h2c || data.len() > self.max_item_bytes {
                        continue;
                    }
                    if mime_type == "image/png" {
                        if !self.sync_images || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
                            continue;
                        }
                        let hash = sha256_bytes(&data);
                        self.last_local_hash = Some(hash);
                        self.cached_local_png = data.to_vec();
                        self.status = format!("Applying PNG {}B...", data.len());
                        let _ = self
                            .png_cmd_tx
                            .try_send(PngClipCmd::Write { png: data.to_vec() });
                    } else if let Ok(text) = std::str::from_utf8(&data) {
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

        // 2. Check local text clipboard cleanly WITHOUT blocking the macOS SDL3 main thread!
        //    - On macOS: NEVER call synchronous `SDL_GetClipboardText()` (`NSPasteboard` XPC /
        //      Universal Clipboard Handoff can freeze the main thread for 2-5 seconds!). Trigger
        //      background `PollText` strictly on `Event::ClipboardUpdate` (`text_clipboard_dirty`).
        //    - On Windows: gate SDL3 text reads on `Event::ClipboardUpdate` (`text_clipboard_dirty`).
        //    - On Linux: keep lightweight 250ms SDL3 polling.
        if allow_c2h
            && self
                .last_poll
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
        {
            self.last_poll = Some(Instant::now());
            let mut sent_text_offer = false;
            if cfg!(target_os = "macos") {
                if self.text_clipboard_dirty && !self.text_poll_inflight {
                    self.text_clipboard_dirty = false;
                    if self
                        .png_cmd_tx
                        .try_send(PngClipCmd::PollText {
                            max_bytes: self.max_item_bytes,
                        })
                        .is_ok()
                    {
                        self.text_poll_inflight = true;
                    }
                }
            } else {
                let should_poll_text = if cfg!(target_os = "windows") {
                    self.text_clipboard_dirty
                } else {
                    true
                };
                if should_poll_text {
                    self.text_clipboard_dirty = false;
                    // Guardrail §2.4: skip password-manager concealed/sensitive clipboard entries.
                    if !platform_clipboard_is_sensitive() {
                        let cb = video.clipboard();
                        if cb.has_clipboard_text()
                            && let Ok(text) = cb.clipboard_text()
                        {
                            sent_text_offer = self.offer_local_utf8(text.into_bytes(), sess);
                        }
                    }
                }
            }

            // 3. Trigger non-blocking OS `image/png` clipboard poll on background worker:
            // On Windows/macOS, gate strictly on SDL3 `Event::ClipboardUpdate` (eliminates
            // spawning PowerShell / osascript every 750ms while idle!). On Linux Wayland/X11,
            // fall back to 750ms polling because wl-paste is near-zero overhead.
            let should_poll_png = if cfg!(any(target_os = "windows", target_os = "macos")) {
                self.os_clipboard_dirty
            } else {
                self.os_clipboard_dirty
                    || self
                        .last_png_poll
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(750))
            };
            if !sent_text_offer && self.sync_images && !self.png_poll_inflight && should_poll_png {
                self.os_clipboard_dirty = false;
                self.last_png_poll = Some(Instant::now());
                if self
                    .png_cmd_tx
                    .try_send(PngClipCmd::Poll {
                        max_bytes: self.max_item_bytes,
                    })
                    .is_ok()
                {
                    self.png_poll_inflight = true;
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
    last_mouse_step: Option<Instant>,
    mouse_rem_x: f32,
    mouse_rem_y: f32,
}

impl OpenGamepadSlot {
    fn neutralize(&mut self, sess: &ActiveClientSession, slot: u8) {
        if self.last_buttons != 0 {
            sess.send_gamepad_buttons(slot, 0);
        }
        if self.last_analog != Default::default() {
            sess.send_gamepad_analog(slot, 0, 0, 0, 0, 0, 0);
        }
        if self.has_imu {
            sess.send_gamepad_imu(slot, [0; 3], [0; 3]);
        }
        self.clear_history();
    }

    fn clear_history(&mut self) {
        self.last_buttons = 0;
        self.last_analog = Default::default();
        self.last_mouse_step = None;
        self.mouse_rem_x = 0.0;
        self.mouse_rem_y = 0.0;
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct InputAccess {
    keyboard_mouse: bool,
    gamepad: bool,
}

impl InputAccess {
    fn for_session(p: ClientSessionPermissions, role: ClientControlRole) -> Self {
        let controller = !p.view_only && role == ClientControlRole::Controller;
        Self {
            keyboard_mouse: controller && p.allow_keyboard_mouse,
            gamepad: controller && p.allow_gamepad,
        }
    }
}

#[derive(Default)]
enum StartHold {
    #[default]
    Released,
    Pressed(Instant),
    Triggered,
}

impl StartHold {
    fn suspend(&mut self, pressed: bool) {
        *self = if pressed {
            Self::Triggered
        } else {
            Self::Released
        };
    }

    fn toggle(&mut self, pressed: bool, enabled: bool, now: Instant) -> bool {
        if !pressed || !enabled {
            self.suspend(pressed);
        } else {
            match *self {
                Self::Released => *self = Self::Pressed(now),
                Self::Pressed(t) if now.duration_since(t) >= Duration::from_millis(700) => {
                    *self = Self::Triggered;
                    return true;
                }
                _ => {}
            }
        }
        false
    }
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
            last_mouse_step: None,
            mouse_rem_x: 0.0,
            mouse_rem_y: 0.0,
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

    fn suspend_start(&self, hold: &mut StartHold) {
        hold.suspend(
            self.slots[0]
                .as_ref()
                .is_some_and(|p| p.pad.button(GpButton::Start)),
        );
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

    #[allow(clippy::too_many_arguments)]
    fn poll_and_send(
        &mut self,
        sess: &ActiveClientSession,
        swap_ab_xy: bool,
        deadzone_pct: u8,
        gyro_enabled: bool,
        start_hold_mouse_enabled: bool,
        mouse_mode_active: &mut bool,
        start_hold: &mut StartHold,
    ) {
        let now = Instant::now();
        let dz_thresh = ((f32::from(deadzone_pct.min(40)) / 100.0) * 32767.0) as i32;
        let apply_dz = |v: i16| -> i16 { if i32::from(v).abs() < dz_thresh { 0 } else { v } };
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let Some(gp) = slot.as_mut() else {
                continue;
            };
            let s_u8 = idx as u8;

            // One toggle per hold. Switching to mouse mode must release the
            // Start button and any stick deflection already sent to the host.
            if idx == 0
                && start_hold.toggle(
                    gp.pad.button(GpButton::Start),
                    start_hold_mouse_enabled,
                    now,
                )
            {
                *mouse_mode_active = !*mouse_mode_active;
                gp.neutralize(sess, s_u8);
                info!(
                    active = *mouse_mode_active,
                    "Gamepad Start-hold mouse control toggled"
                );
            }
            if *mouse_mode_active && idx == 0 {
                let dt_s = gp.last_mouse_step.map_or(1.0 / 120.0, |prev| {
                    now.saturating_duration_since(prev)
                        .as_secs_f32()
                        .clamp(0.0002, 0.05)
                });
                gp.last_mouse_step = Some(now);
                let lx = apply_dz(gp.pad.axis(GpAxis::LeftX));
                let ly = apply_dz(gp.pad.axis(GpAxis::LeftY));
                gp.mouse_rem_x += (f32::from(lx) / 32767.0) * 900.0 * dt_s;
                gp.mouse_rem_y += (f32::from(ly) / 32767.0) * 900.0 * dt_s;
                let dx = gp.mouse_rem_x.trunc() as i16;
                let dy = gp.mouse_rem_y.trunc() as i16;
                gp.mouse_rem_x -= f32::from(dx);
                gp.mouse_rem_y -= f32::from(dy);
                if dx != 0 || dy != 0 {
                    sess.send_relative_mouse(dx, dy);
                }
                continue;
            } else {
                gp.last_mouse_step = None;
                gp.mouse_rem_x = 0.0;
                gp.mouse_rem_y = 0.0;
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

            // 6-axis Gyro + Accel IMU at ~120Hz (8ms) when enabled in settings & supported by controller
            if gyro_enabled
                && gp.has_imu
                && now.duration_since(gp.last_imu_sent) >= Duration::from_millis(8)
            {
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

pub fn run_stream_cli<I, T>(args: I) -> Result<(), Box<dyn std::error::Error>>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = ClientCli::parse_from(args);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if cli.session_ipc {
        // Guardrail #3: in `--session-ipc` mode ALL logs go strictly to stderr so stdout stays 100% pure JSON-Lines.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    }

    if let Some(out_dir) = &cli.dump_hud_snapshots {
        return hud_snapshot::render_hud_visual_snapshots(out_dir);
    }

    let settings_path = cli
        .config
        .clone()
        .unwrap_or_else(default_client_settings_path);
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
    let resolved_cli_pin = cli.pin.clone().or_else(|| {
        cli.pin_env
            .as_deref()
            .and_then(|var| std::env::var(var).ok())
            .filter(|s| !s.trim().is_empty())
    });
    let resolved_cli_password = cli
        .password_env
        .as_deref()
        .and_then(|var| std::env::var(var).ok())
        .filter(|s| !s.is_empty());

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
            resolved_cli_pin,
            resolved_cli_password,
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
    let mut ipc_connected_session: Option<Arc<ActiveClientSession>> = None;
    let mut ipc_connected_decoder: Option<DecodeWorker> = None;
    let mut last_connected_opts: Option<ConnectOptions> = None;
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
                    preferred_ip,
                    udp_port,
                    host_id,
                    host_name: _,
                    preset,
                    pin,
                    unattended_password,
                    theme,
                    locale,
                    hud_mode,
                    settings,
                    app_id,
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
                    let res_w = client_settings.video.width.clamp(640, 7680) & !1;
                    let res_h = client_settings.video.height.clamp(480, 4320) & !1;
                    let target_fps = client_settings.video.fps.clamp(15, 360);
                    let constant_fps =
                        client_settings.video.frame_rate_mode == FrameRateMode::FixedCfr;
                    let (pref_codec, auto_codec) = match client_settings.video.codec {
                        CodecPreference::Auto => (VideoCodec::Hevc, true),
                        CodecPreference::H264 => (VideoCodec::H264, false),
                        CodecPreference::Hevc => (VideoCodec::Hevc, false),
                        CodecPreference::Av1 => (VideoCodec::Av1, false),
                    };
                    let pref_audio_layout =
                        parse_audio_layout(&client_settings.audio.channel_layout);

                    let zt_cidrs: Vec<(std::net::Ipv4Addr, u8)> = rt
                        .block_on(prismlink_net::zerotier::detect_local_zerotier_networks())
                        .into_iter()
                        .flat_map(|n| n.assigned_ipv4)
                        .collect();
                    let classify_source = |ip: std::net::IpAddr| -> prismlink_net::EndpointSource {
                        if prismlink_net::prober::is_tailscale_cgnat_ip(ip) {
                            prismlink_net::EndpointSource::Tailscale
                        } else if let std::net::IpAddr::V4(v4) = ip
                            && zt_cidrs.iter().any(|&(net_ip, prefix)| {
                                prismlink_net::zerotier::ipv4_in_cidr(v4, net_ip, prefix)
                            })
                        {
                            prismlink_net::EndpointSource::ZeroTier
                        } else {
                            prismlink_net::EndpointSource::StaticManual
                        }
                    };
                    let mut candidates = Vec::new();
                    if let Ok(primary_tcp) = target.parse::<SocketAddr>() {
                        candidates.push(prismlink_net::CandidateEndpoint {
                            source: classify_source(primary_tcp.ip()),
                            tcp_addr: primary_tcp,
                            udp_addr: SocketAddr::new(primary_tcp.ip(), udp_port),
                            tailscale_derp_region: None,
                        });
                    }
                    let fallback_port = candidates
                        .first()
                        .map(|c| c.tcp_addr.port())
                        .unwrap_or(prismlink_net::DEFAULT_TCP_PORT);
                    for raw in candidate_addrs {
                        let parsed_tcp = raw.parse::<SocketAddr>().ok().or_else(|| {
                            raw.parse::<std::net::IpAddr>()
                                .ok()
                                .map(|ip| SocketAddr::new(ip, fallback_port))
                        });
                        if let Some(tcp) = parsed_tcp
                            && !candidates.iter().any(|c| c.tcp_addr == tcp)
                        {
                            candidates.push(prismlink_net::CandidateEndpoint {
                                source: classify_source(tcp.ip()),
                                tcp_addr: tcp,
                                udp_addr: SocketAddr::new(tcp.ip(), udp_port),
                                tailscale_derp_region: None,
                            });
                        }
                    }
                    if candidates.is_empty() {
                        IpcBridge::emit(&IpcEvent::Error {
                            code: "invalid_target".into(),
                            message: format!("Invalid target address '{target}'"),
                        });
                        return Ok(());
                    }

                    let parsed_preferred_ip = preferred_ip
                        .as_deref()
                        .and_then(|s| s.trim().parse::<std::net::IpAddr>().ok());
                    let parsed_hid = host_id
                        .as_deref()
                        .and_then(|s| prismlink_protocol::parse_compact_or_full_node_id(s).ok());
                    let mut opts = ConnectOptions {
                        device_policy_path: Some(
                            prismlink_client_core::connector::default_host_data_dir()
                                .join("paired_devices.toml"),
                        ),
                        client_name: "PrismLink-Desktop".into(),
                        candidates,
                        preferred_ip: parsed_preferred_ip,
                        expected_host_id: parsed_hid,
                        require_pinned_host_for_password: true,
                        pairing_pin: pin,
                        unattended_password,
                        preset: initial_preset,
                        preferred_codec: pref_codec,
                        prefer_auto_codec: auto_codec,
                        preferred_audio_layout: pref_audio_layout,
                        prefer_hdr10: client_settings.video.hdr10 || cli.hdr10,
                        prefer_yuv444: want_444,
                        target_width: res_w,
                        target_height: res_h,
                        target_fps,
                        constant_fps,
                        bitrate_kbps: Some(client_settings.video.bitrate_kbps),
                        mute_host_speakers: client_settings.audio.mute_host_speakers,
                        request_auto_unlock: client_settings.session.auto_unlock_on_connect,
                        abr_enabled: client_settings.video.abr_enabled,
                        enable_camera_uplink: client_settings.camera.enabled,
                        app_id: app_id
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| cli.app_id.clone()),
                        quit_app_on_disconnect: client_settings.session.quit_app_on_disconnect,
                        clipboard_enabled: client_settings.clipboard.enabled,
                        clipboard_direction: client_settings.clipboard.direction,
                        clipboard_max_mb: client_settings.clipboard.max_item_mb,
                        file_transfer_enabled: client_settings.file_transfer.enabled
                            && !client_settings.session.view_only,
                        file_receive_mode: client_settings.file_transfer.receive_mode,
                        file_save_dir: PathBuf::from(
                            &client_settings.file_transfer.default_save_dir,
                        ),
                        file_max_mb: client_settings.file_transfer.max_file_mb,
                        file_rate_limit_mbps: client_settings.file_transfer.rate_limit_mbps,
                        relay_server: client_settings.session.relay_server.clone(),
                        relay_key: client_settings.session.relay_key.clone(),
                        resume_session_id: 0,
                        resume_token: Vec::new(),
                    };
                    IpcBridge::emit(&IpcEvent::Connecting {
                        target: target.clone(),
                    });
                    match run_ipc_connect_with_cancel(&rt, &client_identity, opts.clone(), &bridge)
                    {
                        None => {
                            IpcBridge::emit(&IpcEvent::Disconnected {
                                reason: "cancelled".into(),
                            });
                            return Ok(());
                        }
                        Some(Ok(ConnectOutcome::Connected(sess))) => {
                            sess.apply_audio_dsp_config(settings_to_dsp_config(&client_settings));
                            let video_cfg = sess.active_video_config.read().unwrap().clone();
                            let dec = DecodeWorker::spawn(
                                &sess,
                                video_cfg.codec,
                                client_settings.video.decoder_mode,
                                client_settings.video.render_backend
                                    != RenderBackendPreference::Compatibility,
                            )?;
                            let (link_profile, rtt_ms, derp_region) = {
                                let tel = sess.telemetry.read().unwrap();
                                (
                                    format!("{:?}", tel.link_kind),
                                    tel.waterfall.network_rtt_ms,
                                    tel.derp_region.clone(),
                                )
                            };
                            let resolved_udp = if sess.negotiated.host_udp_port > 0 {
                                sess.negotiated.host_udp_port as u16
                            } else {
                                opts.candidates
                                    .first()
                                    .map(|c| c.udp_addr.port())
                                    .unwrap_or(udp_port)
                            };
                            known_hosts.upsert_connected(
                                sess.host_id,
                                &sess.host_name,
                                "prismlink",
                                sess.host_tcp_addr,
                                resolved_udp,
                                initial_preset,
                            );
                            known_hosts.update_cached_apps(
                                sess.host_id,
                                sess.negotiated
                                    .apps
                                    .iter()
                                    .map(|a| (a.id.clone(), a.name.clone()))
                                    .collect(),
                            );
                            let _ = known_hosts.save(&known_hosts_path);
                            IpcBridge::emit(&IpcEvent::HandshakeAccepted {
                                host_name: sess.host_name.clone(),
                                link_profile,
                                rtt_ms,
                                derp_region,
                            });
                            opts.expected_host_id = Some(sess.host_id);
                            opts.pairing_pin = None;
                            last_connected_opts = Some(opts);
                            ipc_connected_session = Some(Arc::from(sess));
                            ipc_connected_decoder = Some(dec);
                            break;
                        }
                        Some(Ok(ConnectOutcome::PinRequired {
                            host_id,
                            host_name,
                            host_fingerprint,
                            unattended_password_accepted,
                        })) => {
                            // TOFU pin: bind expected_host_id before user enters PIN so MITM cannot swap host (M-1)
                            opts.expected_host_id = Some(host_id);
                            opts.pairing_pin = None;
                            current_opts = Some(opts);
                            IpcBridge::emit(&IpcEvent::PinRequired {
                                host_name,
                                fingerprint: host_fingerprint,
                                unattended_password_accepted,
                            });
                        }
                        Some(Err(ClientError::ApprovalDenied(reason))) => {
                            IpcBridge::emit(&IpcEvent::ApprovalDenied { reason });
                            return Ok(());
                        }
                        Some(Err(e)) => {
                            let msg = e.to_string();
                            let lower = msg.to_ascii_lowercase();
                            if lower.contains("pin")
                                || lower.contains("password")
                                || lower.contains("401")
                            {
                                opts.pairing_pin = None;
                                current_opts = Some(opts);
                                IpcBridge::emit(&IpcEvent::PinRejected {
                                    reason: msg,
                                    retry_after_secs: if lower.contains("429")
                                        || lower.contains("too many")
                                    {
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
                                return Ok(());
                            }
                        }
                    }
                }
                IpcCommand::SubmitPin { pin } => {
                    if let Some(mut opts) = current_opts.clone() {
                        opts.pairing_pin = Some(pin);
                        opts.unattended_password = None;
                        match run_ipc_connect_with_cancel(
                            &rt,
                            &client_identity,
                            opts.clone(),
                            &bridge,
                        ) {
                            None => {
                                IpcBridge::emit(&IpcEvent::Disconnected {
                                    reason: "cancelled".into(),
                                });
                                return Ok(());
                            }
                            Some(Ok(ConnectOutcome::Connected(sess))) => {
                                sess.apply_audio_dsp_config(settings_to_dsp_config(
                                    &client_settings,
                                ));
                                let video_cfg = sess.active_video_config.read().unwrap().clone();
                                let dec = DecodeWorker::spawn(
                                    &sess,
                                    video_cfg.codec,
                                    client_settings.video.decoder_mode,
                                    client_settings.video.render_backend
                                        != RenderBackendPreference::Compatibility,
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
                                known_hosts.update_cached_apps(
                                    sess.host_id,
                                    sess.negotiated
                                        .apps
                                        .iter()
                                        .map(|a| (a.id.clone(), a.name.clone()))
                                        .collect(),
                                );
                                let _ = known_hosts.save(&known_hosts_path);
                                IpcBridge::emit(&IpcEvent::HandshakeAccepted {
                                    host_name: sess.host_name.clone(),
                                    link_profile,
                                    rtt_ms,
                                    derp_region,
                                });
                                opts.expected_host_id = Some(sess.host_id);
                                opts.pairing_pin = None;
                                last_connected_opts = Some(opts);
                                ipc_connected_session = Some(Arc::from(sess));
                                ipc_connected_decoder = Some(dec);
                                break;
                            }
                            Some(Ok(ConnectOutcome::PinRequired {
                                host_id,
                                host_name,
                                host_fingerprint,
                                unattended_password_accepted,
                            })) => {
                                opts.expected_host_id = Some(host_id);
                                opts.pairing_pin = None;
                                current_opts = Some(opts);
                                IpcBridge::emit(&IpcEvent::PinRequired {
                                    host_name,
                                    fingerprint: host_fingerprint,
                                    unattended_password_accepted,
                                });
                            }
                            Some(Err(ClientError::ApprovalDenied(reason))) => {
                                IpcBridge::emit(&IpcEvent::ApprovalDenied { reason });
                                return Ok(());
                            }
                            Some(Err(e)) => {
                                let msg = e.to_string();
                                let lower = msg.to_ascii_lowercase();
                                if lower.contains("pin")
                                    || lower.contains("password")
                                    || lower.contains("401")
                                    || lower.contains("429")
                                    || lower.contains("too many")
                                    || lower.contains("invalid")
                                    || lower.contains("expired")
                                    || lower.contains("auth")
                                {
                                    IpcBridge::emit(&IpcEvent::PinRejected {
                                        reason: msg,
                                        retry_after_secs: if lower.contains("429")
                                            || lower.contains("too many")
                                        {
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
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
                IpcCommand::SubmitUnattendedPassword { password } => {
                    if let Some(mut opts) = current_opts.clone() {
                        opts.pairing_pin = None;
                        opts.unattended_password = Some(password);
                        match run_ipc_connect_with_cancel(
                            &rt,
                            &client_identity,
                            opts.clone(),
                            &bridge,
                        ) {
                            None => {
                                IpcBridge::emit(&IpcEvent::Disconnected {
                                    reason: "cancelled".into(),
                                });
                                return Ok(());
                            }
                            Some(Ok(ConnectOutcome::Connected(sess))) => {
                                sess.apply_audio_dsp_config(settings_to_dsp_config(
                                    &client_settings,
                                ));
                                let video_cfg = sess.active_video_config.read().unwrap().clone();
                                let dec = DecodeWorker::spawn(
                                    &sess,
                                    video_cfg.codec,
                                    client_settings.video.decoder_mode,
                                    client_settings.video.render_backend
                                        != RenderBackendPreference::Compatibility,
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
                                known_hosts.update_cached_apps(
                                    sess.host_id,
                                    sess.negotiated
                                        .apps
                                        .iter()
                                        .map(|a| (a.id.clone(), a.name.clone()))
                                        .collect(),
                                );
                                let _ = known_hosts.save(&known_hosts_path);
                                IpcBridge::emit(&IpcEvent::HandshakeAccepted {
                                    host_name: sess.host_name.clone(),
                                    link_profile,
                                    rtt_ms,
                                    derp_region,
                                });
                                opts.expected_host_id = Some(sess.host_id);
                                opts.pairing_pin = None;
                                last_connected_opts = Some(opts);
                                ipc_connected_session = Some(Arc::from(sess));
                                ipc_connected_decoder = Some(dec);
                                break;
                            }
                            Some(Ok(ConnectOutcome::PinRequired {
                                host_id,
                                host_name,
                                host_fingerprint,
                                unattended_password_accepted,
                            })) => {
                                opts.expected_host_id = Some(host_id);
                                current_opts = Some(opts);
                                IpcBridge::emit(&IpcEvent::PinRequired {
                                    host_name,
                                    fingerprint: host_fingerprint,
                                    unattended_password_accepted,
                                });
                            }
                            Some(Err(ClientError::ApprovalDenied(reason))) => {
                                IpcBridge::emit(&IpcEvent::ApprovalDenied { reason });
                                return Ok(());
                            }
                            Some(Err(e)) => {
                                let msg = e.to_string();
                                let lower = msg.to_ascii_lowercase();
                                if lower.contains("pin")
                                    || lower.contains("password")
                                    || lower.contains("401")
                                    || lower.contains("429")
                                    || lower.contains("too many")
                                    || lower.contains("invalid")
                                    || lower.contains("expired")
                                    || lower.contains("auth")
                                {
                                    IpcBridge::emit(&IpcEvent::PinRejected {
                                        reason: msg,
                                        retry_after_secs: if lower.contains("429")
                                            || lower.contains("too many")
                                        {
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
                                    return Ok(());
                                }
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
                | IpcCommand::ToggleCamera { .. }
                | IpcCommand::FocusWindow => {}
            }
        }
        ipc_bridge = Some(bridge);
    }

    // Separate Windows taskbar grouping & distinct icon from the PrismLink control panel.
    #[cfg(target_os = "windows")]
    set_windows_stream_app_user_model_id();

    // Set SDL3 app metadata BEFORE sdl3::init() so Wayland `app_id` matches the distinct
    // `com.crackrammer.prismlink.stream.desktop` stream window icon (case-sensitive under KDE KWin!).
    let _ = sdl3::hint::set("SDL_APP_ID", STREAM_WINDOW_APP_ID);
    let _ = sdl3::set_app_metadata(
        Some("PrismLink Remote Stream"),
        Some(env!("CARGO_PKG_VERSION")),
        Some(STREAM_WINDOW_APP_ID),
    );

    if let Some(td) = cli.target_display.as_deref().map(str::trim)
        && !td.is_empty()
    {
        client_settings.video.target_display = Some(td.to_owned());
    }

    // Configure SDL3 keyboard grab & macOS Borderless Fullscreen hints BEFORE sdl3::init():
    // - Ensure Alt+Tab / Super shortcuts are captured when `set_keyboard_grab(true)` is active.
    // - In Borderless Fullscreen (and Windowed toggle), disable macOS native Spaces fullscreen so
    //   borderless windows fill the chosen monitor immediately without blanking other monitors or
    //   blocking multi-monitor transitions.
    let _ = sdl3::hint::set("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
    if client_settings.video.display_mode != DisplayWindowMode::Fullscreen {
        let _ = sdl3::hint::set("SDL_VIDEO_MAC_FULLSCREEN_SPACES", "0");
    }

    // Initialize SDL3 (Video + Multi-Channel Audio + Mic + Multi-Gamepad) + zero-queue wgpu/Vulkan + egui
    let sdl = sdl3::init()?;
    let video = sdl.video()?;
    if let Ok(ev_sub) = sdl.event() {
        let _ = ev_sub.register_custom_event::<VideoFrameReadyWake>();
        let _ = SDL_VIDEO_WAKE.set(ev_sub.event_sender());
    }
    #[cfg(target_os = "macos")]
    set_macos_stream_dock_icon();
    if client_settings.session.keep_awake {
        let _ = video.disable_screen_saver();
    }
    // Keep one `AudioSubsystem` handle on the main thread so `SDL_QuitSubSystem(SDL_INIT_AUDIO)`
    // runs strictly on the main thread AFTER `audio_rt` joins on drop.
    let _sdl_audio_keepalive = sdl.audio().ok();
    let init_audio_player = sdl.audio().ok().map(|a| {
        let mut p = SdlAudioPlayer::new(
            a,
            client_settings
                .audio
                .output_device
                .clone()
                .unwrap_or_default(),
        );
        p.volume = (client_settings.audio.output_volume_percent as f32 / 100.0).clamp(0.0, 2.0);
        p
    });
    let init_mic_recorder = sdl.audio().ok().map(|a| {
        SdlMicRecorder::new(
            a,
            client_settings
                .audio
                .input_device
                .clone()
                .unwrap_or_default(),
        )
    });
    let mut audio_muted = false;
    let mut audio_volume =
        (client_settings.audio.output_volume_percent as f32 / 100.0).clamp(0.0, 2.0);
    let mut gamepad_mgr = sdl.gamepad().ok().map(SdlGamepadManager::new);
    let mut clipboard_bridge = ClientClipboardBridge::new();
    clipboard_bridge.apply_settings(&client_settings.clipboard);

    let hotkey_matcher = HotkeyMatcher::new(client_settings.hotkeys.clone());
    let mut macos_key_grab = MacosKeyGrabber::new(hotkey_matcher.clone());
    let mut macos_pressed_hids: HashSet<u16> = HashSet::new();
    let mut sdl_pressed_hids: HashSet<u16> = HashSet::new();
    let mut pressed_mouse_buttons: HashSet<u8> = HashSet::new();
    let mut scroll_acc = ScrollAccumulator::default();
    let mut prev_can_send_host_input = false;
    let mut prev_can_send_host_keyboard = false;
    let mut shortcut_passthrough_paused = false;
    let mut macos_tcc_toast_shown = false;
    let mut hud_hide_hint_shown = false;
    let mut pending_hotkeys: Vec<HotkeyAction> = Vec::with_capacity(4);
    let mut camera_pumper = CameraUplinkPumper::new();
    let mut view_only = client_settings.session.view_only;
    let mut host_speakers_muted = client_settings.audio.mute_host_speakers;
    let mut pointer_in_window = true;
    let mut last_mouse_logical = (0.0f32, 0.0f32);
    let fullscreen_pref_mode = match client_settings.video.display_mode {
        DisplayWindowMode::Fullscreen => DisplayWindowMode::Fullscreen,
        _ => DisplayWindowMode::Borderless,
    };
    let mut is_fullscreen = matches!(
        client_settings.video.display_mode,
        DisplayWindowMode::Borderless | DisplayWindowMode::Fullscreen
    );
    let mut gamepad_mouse_mode = false;
    let mut gamepad_start_hold = StartHold::default();
    let mut gamepad_forwarding = false;
    let mut gamepad_session = None;
    let mut active_file_transfers: Vec<FileTransferUiItem> = Vec::new();
    let mut pending_file_offers: Vec<PendingFileOfferUi> = Vec::new();
    let mut file_browser = FileBrowserUiState::default();
    let mut chat_ui = ChatUiState::default();
    let mut whiteboard_ui = WhiteboardUiState::default();
    let mut recording_started_at: Option<Instant> = None;
    let mut capture_status: Option<String> = None;
    let (mut capture_tx, mut capture_rx) = mpsc::channel::<CaptureEvent>();
    let mut screenshot_requested_at: Option<Instant> = None;
    let mut pending_power_confirm: Option<RemotePowerAction> = None;
    let mut power_status: Option<String> = None;
    let mut pending_handoff: Option<PendingHandoffUi> = None;
    let mut prev_control_role: Option<ClientControlRole> = None;
    let mut smart_hybrid = SmartHybridMouseState::default();
    let mut expect_non_retryable_disconnect = false;
    let mut video_rotation_quarter_turns: u32 = 0;
    let mut android_touch_swipe_mode = true;
    let mut android_autofit_session_id: Option<u64> = None;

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
    let voice_segmenter = Arc::new(Mutex::new(VoiceSegmenter::new()));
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
    let mut audio_rt = AudioRtWorker::spawn(
        init_audio_player,
        init_mic_recorder,
        AudioRtRuntimeParams {
            muted: audio_muted,
            mute_when_unfocused: client_settings.audio.mute_when_unfocused,
            window_focused: true,
            volume: audio_volume,
            voice_mode,
            ptt_held,
            voice_typing_recording: voice_typing.recording,
            input_gain_percent: client_settings.audio.input_gain_percent,
            vad_threshold_db: client_settings.audio.vad_threshold_db,
        },
        voice_segmenter.clone(),
        asr_engine.clone(),
        asr_result_tx.clone(),
    );
    let mut active_virtual_display_id: Option<u32> = None;

    let mut local_sdl_displays = enumerate_local_sdl_displays(&video);
    let local_display_specs: Vec<LocalDisplaySpec> =
        local_sdl_displays.iter().map(|d| d.spec.clone()).collect();
    let mut active_local_display_idx = resolve_target_display_index(
        &local_display_specs,
        client_settings.video.target_display.as_deref(),
    )
    .unwrap_or(0);
    let mut local_displays_hud = local_displays_to_hud_items(&local_sdl_displays);

    let mut win_builder = video.window("PrismLink", 1280, 800);
    win_builder.resizable().high_pixel_density();
    if let Some(target) = local_sdl_displays.get(active_local_display_idx) {
        if is_fullscreen {
            win_builder.position(target.bounds.x(), target.bounds.y());
        } else {
            let u = target.usable_bounds;
            let init_win_w = 1280i32.min(u.width().max(640) as i32);
            let init_win_h = 800i32.min(u.height().max(480) as i32);
            let px = u.x() + ((u.width() as i32 - init_win_w) / 2).max(0);
            let py = u.y() + ((u.height() as i32 - init_win_h) / 2).max(0);
            win_builder.position(px, py);
        }
    }
    let mut window = win_builder.build()?;
    set_sdl_window_icon(&mut window);
    apply_window_display_and_mode(
        &mut window,
        &local_sdl_displays,
        active_local_display_idx,
        client_settings.video.display_mode,
    );
    // Explicitly activate & raise the streaming window (essential on macOS when spawned as an
    // isolated `--session-ipc` child process from the Tauri launcher so Cocoa makes it keyWindow).
    let _ = window.raise();
    let mut window_focused = window.has_input_focus();

    let (init_w, init_h) = window.size_in_pixels();
    let mut renderer = create_wgpu_renderer_for_window(
        &window,
        client_settings.video.render_backend,
        init_w,
        init_h,
    )?;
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
    struct ClientHudToast {
        title: String,
        body: String,
        remaining: Option<Duration>,
        last_tick: Instant,
        hovered: bool,
        open_chat_on_click: bool,
    }
    impl ClientHudToast {
        fn new(
            title: String,
            body: String,
            open_chat_on_click: bool,
            notif: &prismlink_client_core::ClientNotificationSettings,
        ) -> Self {
            Self {
                title,
                body,
                remaining: notif.toast_timeout(),
                last_tick: Instant::now(),
                hovered: false,
                open_chat_on_click,
            }
        }
    }
    let mut active_toast: Option<ClientHudToast> = None;
    struct ReconnectAttempt {
        handle: tokio::task::JoinHandle<Result<ConnectOutcome, ClientError>>,
        progress: tokio::sync::mpsc::UnboundedReceiver<ConnectProgressEvent>,
        awaiting_approval: bool,
    }
    struct ReconnectController {
        opts: ConnectOptions,
        host_name: String,
        attempt: u32,
        max_attempts: u32,
        base_interval_secs: u64,
        next_retry_at: Instant,
        last_error: Option<String>,
        last_tick_secs: u32,
        inflight: Option<ReconnectAttempt>,
    }
    let mut reconnect_state: Option<ReconnectController> = None;
    let mut inflight_connect: Option<InflightConnectJob> = None;
    let mut inflight_discovery: Option<tokio::task::JoinHandle<_>> = None;
    type InflightWolTask = (
        String,
        [u8; 6],
        tokio::task::JoinHandle<Result<(), ClientError>>,
    );
    let mut inflight_wol: Option<InflightWolTask> = None;
    let mut last_emitted_perms: Option<ClientSessionPermissions> = None;
    let mut secondary_windows: Vec<SecondaryDisplayWindow> = Vec::new();
    let mut privacy_black_screen = false;
    let mut match_client_resize_pending: Option<(Instant, u32, u32)> = None;
    let mut auto_relay_attempted_for_session = false;

    let mut dashboard = DashboardState {
        selected_preset: initial_preset,
        selected_codec: initial_codec,
        selected_audio_layout: initial_audio_layout,
        prefer_hdr10: cli.hdr10,
        prefer_yuv444: initial_yuv444,
        theme: hud_theme,
        locale: hud_locale,
        ..DashboardState::default()
    };
    if let Some(addr) = &cli.connect {
        dashboard.direct_addr = addr.clone();
        dashboard.direct_udp_port = cli.udp_port;
    } else if !cli.session_ipc {
        // Initial LAN mDNS + Tailscale LocalAPI + Relay + Saved KnownHosts discovery
        dashboard.host_cards = rt.block_on(discover_unified_hosts_with_relay(
            &known_hosts,
            Duration::from_millis(750),
            true,
            client_settings.session.relay_server.as_deref(),
            client_settings.session.relay_key.as_deref(),
        ));
    }

    let mut active_session: Option<Arc<ActiveClientSession>> = ipc_connected_session;
    let mut active_decoder: Option<DecodeWorker> = ipc_connected_decoder;
    let mut current_decoder_codec: Option<VideoCodec> =
        active_session.as_ref().map(|s| s.negotiated_codec);
    if let Some(dec) = &active_decoder {
        dec.set_want_drm_prime(renderer.wants_drm_prime());
    }
    let mut active_preset = initial_preset;
    let mut osd_mode = initial_osd_mode;
    let mut show_health_drawer = false;
    let mut sdl_mouse = SdlMouseController::default();
    let mut pending_connect_opts: Option<ConnectOptions> = None;

    if let Some(sess) = &active_session {
        let _ = window.set_title(&format!("PrismLink — {}", sess.host_name));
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
        let initial_role = sess.control_state.read().unwrap().your_role;
        prev_control_role = Some(initial_role);
        let initial_locked = !view_only
            && client_settings.input.mouse_mode == MouseMode::RelativeGame
            && initial_role == ClientControlRole::Controller;
        sdl_mouse.set_desired(initial_locked);
        if client_settings.video.resolution_mode == ResolutionMode::MatchClient
            || client_settings.video.fps_mode == FpsMode::MatchDisplay
        {
            let mut vcfg = sess.active_video_config.read().unwrap().clone();
            let mut changed = false;
            // On Wayland, `window.set_fullscreen(true)` configures asynchronously; when launcher
            // IPC already pre-negotiated the monitor's native pixels for fullscreen, wait for the
            // compositor's `Resized`/`PixelSizeChanged` event instead of downgrading to 1280x800.
            let pre_negotiated_fullscreen_ipc =
                cli.session_ipc && is_fullscreen && vcfg.width >= 640 && vcfg.height >= 480;
            if client_settings.video.resolution_mode == ResolutionMode::MatchClient
                && !pre_negotiated_fullscreen_ipc
            {
                let (pw, ph) = window.size_in_pixels();
                let target_w = pw.clamp(640, 7680) & !1;
                let target_h = ph.clamp(480, 4320) & !1;
                if vcfg.width != target_w || vcfg.height != target_h {
                    vcfg.width = target_w;
                    vcfg.height = target_h;
                    changed = true;
                }
            }
            if client_settings.video.fps_mode == FpsMode::MatchDisplay
                && let Some(disp) = local_sdl_displays.get(active_local_display_idx)
            {
                let target_fps = disp.spec.refresh_rate_hz.clamp(15, 360);
                if vcfg.fps != target_fps {
                    vcfg.fps = target_fps;
                    changed = true;
                }
            }
            if changed {
                sess.reconfigure_stream(active_preset, vcfg, None);
            }
        }
    }

    // CLI `--connect` bypasses Dashboard straight into streaming
    if let Some(addr_str) = &cli.connect {
        match addr_str.parse::<SocketAddr>() {
            Ok(tcp_addr) => {
                let local_specs: Vec<LocalDisplaySpec> =
                    local_sdl_displays.iter().map(|d| d.spec.clone()).collect();
                let (res_w, res_h, target_fps, constant_fps) = resolve_video_targets_for_display(
                    &client_settings,
                    &local_specs,
                    active_local_display_idx,
                    cli.width,
                    cli.height,
                    cli.fps,
                );
                let mut opts = ConnectOptions::direct_lan(tcp_addr, cli.udp_port, initial_preset);
                opts.device_policy_path = Some(
                    prismlink_client_core::connector::default_host_data_dir()
                        .join("paired_devices.toml"),
                );
                opts.preferred_codec = initial_codec;
                opts.prefer_auto_codec = initial_auto_codec;
                opts.preferred_audio_layout = initial_audio_layout;
                opts.prefer_hdr10 = cli.hdr10;
                opts.prefer_yuv444 = initial_yuv444;
                opts.target_width = res_w;
                opts.target_height = res_h;
                opts.target_fps = target_fps;
                opts.constant_fps = constant_fps;
                opts.bitrate_kbps = cli.bitrate_kbps;
                opts.mute_host_speakers =
                    cli.mute_host_speakers || client_settings.audio.mute_host_speakers;
                opts.request_auto_unlock = client_settings.session.auto_unlock_on_connect;
                opts.file_transfer_enabled = client_settings.file_transfer.enabled && !view_only;
                opts.file_receive_mode = client_settings.file_transfer.receive_mode;
                opts.app_id = cli.app_id.clone();
                opts.quit_app_on_disconnect = client_settings.session.quit_app_on_disconnect;
                opts.pairing_pin = resolved_cli_pin.clone();
                opts.unattended_password = resolved_cli_password.clone();
                try_start_session(
                    &rt,
                    &client_identity,
                    opts,
                    client_settings.video.decoder_mode,
                    renderer.wants_drm_prime(),
                    &mut dashboard,
                    &mut known_hosts,
                    &known_hosts_path,
                    &mut active_session,
                    &mut active_decoder,
                    &mut pending_connect_opts,
                    &mut active_preset,
                    &mut last_connected_opts,
                    gamepad_mgr.as_ref(),
                    &mut camera_pumper,
                    &mut window,
                    &client_settings,
                    view_only,
                    cli.camera_test_pattern,
                    &mut sdl_mouse,
                    &mut osd_mode,
                    &mut current_decoder_codec,
                );
            }
            Err(e) => {
                dashboard.status_banner = Some(format!("Invalid --connect address: {e}"));
            }
        }
    }

    let mut event_pump = sdl.event_pump()?;
    let mut pending_first_event: Option<Event> = None;
    let mut last_gamepad_poll = Instant::now() - Duration::from_secs(1);
    let mut cached_passive_egui: Option<(Vec<egui::ClippedPrimitive>, [u32; 2], f32, Instant)> =
        None;
    let mut egui_events: Vec<egui::Event> = Vec::with_capacity(64);
    let mut egui_modifiers = egui::Modifiers::default();
    let mut cursor_pos = egui::pos2(0.0, 0.0);
    let start_epoch = Instant::now();
    let mut last_render_at: Option<Instant> = None;
    let mut last_kb_grab: Option<bool> = None;
    let mut ui_dirty = true;
    let mut session_ui_active = active_session.is_some();

    'main_loop: loop {
        let loop_iter_start = Instant::now();
        egui_events.clear();
        let (frame_win_w, frame_win_h) = window.size();
        let (frame_pix_w, frame_pix_h) = window.size_in_pixels();
        let (frame_ppp, frame_rect_w, frame_rect_h, egui_scale_x, egui_scale_y) =
            compute_egui_hidpi_geometry(frame_win_w, frame_win_h, frame_pix_w, frame_pix_h);

        let files_allowed = !view_only
            && client_settings.file_transfer.enabled
            && active_session.as_ref().is_some_and(|session| {
                session
                    .session_permissions
                    .read()
                    .unwrap()
                    .can_transfer_files()
                    && session.control_state.read().unwrap().your_role
                        == ClientControlRole::Controller
            });
        if !files_allowed && file_browser.open {
            file_browser.open = false;
            file_browser.remote_entries.clear();
            file_browser.confirm_delete_path = None;
            file_browser.loading_remote = false;
            ui_dirty = true;
        }

        let access = active_session
            .as_ref()
            .map(|s| {
                let perms = *s.session_permissions.read().unwrap();
                let role = s.control_state.read().unwrap().your_role;
                InputAccess::for_session(perms, role)
            })
            .unwrap_or_default();
        let host_forces_view_only = active_session.is_some() && !access.keyboard_mouse;
        let local_input_paused = active_session.is_none()
            || view_only
            || dashboard.pin_prompt.is_some()
            || voice_typing.open
            || file_browser.open
            || chat_ui.open
            || whiteboard_ui.active
            || !pending_file_offers.is_empty()
            || osd_mode == OsdDisplayMode::ExpandedControlCenter;
        let ui_blocks_host_input = local_input_paused || host_forces_view_only;
        // Both locked Game mode (`mouse_captured == true`, relative deltas) and unlocked Office
        // mode (`mouse_captured == false`, absolute coordinates) actively control the Host
        // whenever no HUD/modal/view-only/observer gate blocks input.
        let can_send_host_input = !ui_blocks_host_input;
        // Decouple keyboard forwarding from `mouse_captured`: whenever the streaming window is
        // focused and no local HUD/modal/view-only gate blocks input, typing MUST always reach
        // the Host.
        let can_send_host_keyboard = !ui_blocks_host_input && window_focused;
        if (prev_can_send_host_keyboard && !can_send_host_keyboard)
            || (prev_can_send_host_input && !can_send_host_input)
            || active_session.is_none()
        {
            release_all_held_remote_inputs(
                active_session.as_deref(),
                &client_settings,
                &mut sdl_pressed_hids,
                &mut macos_pressed_hids,
                &mut pressed_mouse_buttons,
            );
            scroll_acc.reset();
        }
        prev_can_send_host_input = can_send_host_input;
        prev_can_send_host_keyboard = can_send_host_keyboard;
        // When in unlocked Office mode, allow clicking any visible HUD / handoff card / toast
        // without forwarding those clicks to the remote desktop or hiding the local OS cursor.
        let any_floating_overlay = osd_mode != OsdDisplayMode::Hidden
            || pending_handoff.is_some()
            || active_toast.is_some();
        let allow_relative = active_session.is_some()
            && !ui_blocks_host_input
            && window_focused
            && !view_only
            && !host_forces_view_only;
        let pointer_over_video = renderer.is_logical_point_in_video_rect(
            last_mouse_logical.0,
            last_mouse_logical.1,
            frame_win_w,
            frame_win_h,
        );
        let pre_sync_over_hud = !sdl_mouse.actual_relative
            && !ui_blocks_host_input
            && any_floating_overlay
            && egui_ctx.is_pointer_over_area();
        let want_show_cursor_unlocked = compute_want_show_cursor(
            active_session.is_some(),
            ui_blocks_host_input,
            window_focused,
            client_settings.video.cursor_mode,
            false,
            true,
            pointer_in_window,
            pointer_over_video,
            pre_sync_over_hud,
        );
        let want_office_grab = allow_relative
            && is_fullscreen
            && client_settings.input.confine_cursor_in_office_fullscreen;
        // Atomically reconcile SDL3 relative mouse mode, fullscreen mouse grab, and cursor
        // visibility once per frame (enforcing strict mutual exclusion between grab & relative).
        if sdl_mouse.sync(
            &sdl,
            &mut window,
            allow_relative,
            want_office_grab,
            want_show_cursor_unlocked,
            &mut egui_events,
            &mut cursor_pos,
            loop_iter_start,
        ) {
            ui_dirty = true;
        }
        let mouse_captured = sdl_mouse.actual_relative;
        let pointer_over_hud = !mouse_captured
            && !ui_blocks_host_input
            && any_floating_overlay
            && egui_ctx.is_pointer_over_area();
        // Apply ShortcutCaptureScope (Never / Fullscreen / Always) — covers both Borderless &
        // Exclusive Fullscreen, and drives selective macOS CGEventTap interception for Cmd+Space/Tab.
        // Require `can_send_host_keyboard` so opening HUD/modals or losing focus immediately releases
        // keyboard grab back to the local OS instead of blackholing keystrokes.
        let shortcut_capture_configured = active_session.is_some()
            && !shortcut_passthrough_paused
            && match client_settings.input.capture_system_shortcuts {
                ShortcutCaptureScope::Never => false,
                ShortcutCaptureScope::Fullscreen => is_fullscreen,
                ShortcutCaptureScope::Always => true,
            };
        let want_kb_grab = shortcut_capture_configured && can_send_host_keyboard;
        // On macOS, our selective Quartz CGEventTap intercepts OS-reserved chords without touching
        // SDL3's private `CGSSetGlobalHotKeyOperatingMode` (which would silently disable Cmd+Space
        // even when Accessibility wasn't granted or double-grab alongside CGEventTap).
        let want_sdl_kb_grab = want_kb_grab && !cfg!(target_os = "macos");
        if last_kb_grab != Some(want_sdl_kb_grab) {
            window.set_keyboard_grab(want_sdl_kb_grab);
            last_kb_grab = Some(want_sdl_kb_grab);
        }
        macos_key_grab.set_active(want_kb_grab);
        if !macos_key_grab.is_capturing() && !macos_pressed_hids.is_empty() {
            if let Some(sess) = &active_session {
                for raw_hid in macos_pressed_hids.drain() {
                    sess.send_discrete(DiscreteEventKind::Key {
                        hid_usage: remap_hid_for_input_settings(raw_hid, &client_settings),
                        pressed: false,
                    });
                }
            } else {
                macos_pressed_hids.clear();
            }
        }
        // Keep the Accessibility authorization banner visible even when the HUD drawer is open
        // (`ui_blocks_host_input == true`), so the user can actually click "Grant / Reset"!
        let macos_accessibility_needed = shortcut_capture_configured
            && matches!(
                macos_key_grab.status(),
                MacosKeyGrabStatus::NeedsAccessibilityPermission
                    | MacosKeyGrabStatus::TapUnavailable
            );
        if macos_accessibility_needed && want_kb_grab && !macos_tcc_toast_shown {
            macos_tcc_toast_shown = true;
            let zh = hud_locale.is_zh();
            active_toast = Some(ClientHudToast::new(
                if zh {
                    "需授予 macOS 辅助功能权限".to_owned()
                } else {
                    "macOS Accessibility Permission Needed".to_owned()
                },
                if zh {
                    "授予后即可在无边框/全屏下拦截 Win/Cmd+Space、Cmd+Tab 并透传到远端；打开悬浮控制面板可一键授权。".to_owned()
                } else {
                    "Grant Accessibility in System Settings to capture Cmd+Space / Cmd+Tab in fullscreen; open the HUD drawer to authorize.".to_owned()
                },
                false,
                &client_settings.notifications,
            ));
            ui_dirty = true;
        }
        pending_hotkeys.clear();

        let primary_win_id = window.id();
        for event in pending_first_event
            .take()
            .into_iter()
            .chain(event_pump.poll_iter())
        {
            match event {
                Event::Quit { .. } => break 'main_loop,
                Event::Window {
                    window_id,
                    win_event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if window_id == primary_win_id {
                        break 'main_loop;
                    }
                    if let Some(pos) = secondary_windows
                        .iter()
                        .position(|sw| sw.window.id() == window_id)
                    {
                        let closed = secondary_windows.remove(pos);
                        if let Some(sess) = &active_session {
                            sess.close_display_stream(closed.stream_id);
                        }
                        ui_dirty = true;
                    }
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::PixelSizeChanged(w, h) | WindowEvent::Resized(w, h),
                    ..
                } => {
                    if window_id == primary_win_id {
                        let (pw, ph) = window.size_in_pixels();
                        let eff_w = pw.max(w.max(0) as u32);
                        let eff_h = ph.max(h.max(0) as u32);
                        if eff_w >= 64 && eff_h >= 64 {
                            renderer.resize(eff_w, eff_h);
                            ui_dirty = true;
                            if active_session.is_some()
                                && client_settings.video.resolution_mode
                                    == ResolutionMode::MatchClient
                            {
                                match_client_resize_pending = Some((
                                    Instant::now() + Duration::from_millis(400),
                                    eff_w,
                                    eff_h,
                                ));
                            }
                        }
                    } else if let Some(sw) = secondary_windows
                        .iter_mut()
                        .find(|sw| sw.window.id() == window_id)
                    {
                        let (pw, ph) = sw.window.size_in_pixels();
                        let eff_w = pw.max(w.max(0) as u32);
                        let eff_h = ph.max(h.max(0) as u32);
                        if eff_w >= 64 && eff_h >= 64 {
                            sw.renderer.resize(eff_w, eff_h);
                        }
                    }
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::FocusLost,
                    ..
                } => {
                    if window_id == primary_win_id {
                        window_focused = false;
                        macos_key_grab.set_active(false);
                        sdl_mouse.on_focus_lost(
                            &sdl,
                            &mut window,
                            &mut egui_events,
                            &mut cursor_pos,
                        );
                    }
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    scroll_acc.reset();
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::FocusGained,
                    ..
                } => {
                    if window_id == primary_win_id {
                        window_focused = true;
                        sdl_mouse.on_focus_gained();
                        macos_key_grab.refresh_now();
                        ui_dirty = true;
                    }
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::MouseEnter,
                    ..
                } => {
                    if window_id == primary_win_id {
                        pointer_in_window = true;
                    }
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::MouseLeave,
                    ..
                } => {
                    if window_id == primary_win_id {
                        pointer_in_window = false;
                        sdl_mouse.show_cursor_immediately(&sdl);
                    }
                }
                Event::Window {
                    window_id,
                    win_event: WindowEvent::DisplayChanged(_),
                    ..
                } => {
                    if window_id == primary_win_id {
                        local_sdl_displays = enumerate_local_sdl_displays(&video);
                        local_displays_hud = local_displays_to_hud_items(&local_sdl_displays);
                        if let Ok(cur_disp) = window.get_display() {
                            let cur_id = cur_disp.to_ll();
                            if let Some(pos) = local_sdl_displays
                                .iter()
                                .position(|d| d.display.to_ll() == cur_id)
                            {
                                active_local_display_idx = pos;
                                if client_settings.video.fps_mode == FpsMode::MatchDisplay
                                    && let Some(sess) = &active_session
                                {
                                    let hz =
                                        local_sdl_displays[pos].spec.refresh_rate_hz.clamp(15, 360);
                                    let mut vcfg = sess.active_video_config.read().unwrap().clone();
                                    if vcfg.fps != hz {
                                        vcfg.fps = hz;
                                        sess.reconfigure_stream(active_preset, vcfg, None);
                                    }
                                }
                                ui_dirty = true;
                            }
                        }
                    }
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
                    {
                        if slot == 0 {
                            gamepad_start_hold = StartHold::default();
                            gamepad_mouse_mode = false;
                        }
                        if let Some(sess) = &active_session {
                            sess.detach_gamepad(slot);
                        }
                    }
                }
                Event::KeyDown {
                    window_id,
                    keycode,
                    scancode,
                    keymod,
                    repeat,
                    ..
                } => {
                    if window_id == primary_win_id {
                        window_focused = true;
                    }
                    egui_modifiers = sdl_mod_to_egui(keymod);
                    if hotkey_matcher.is_ptt_key(keycode) {
                        ptt_held = true;
                    }

                    // Non-blocking control handoff approval/denial (`Ctrl+Alt+Y/N`, plus
                    // `Ctrl+Shift+Y/N` when KDE-safe hotkeys are active) works smoothly even
                    // while mouse-locked inside a full-screen FPS game.
                    let kde_safe_handoff = client_settings.hotkeys.profile
                        == prismlink_client_core::HotkeyProfile::KdeSafe;
                    let handoff_mod_match = keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD)
                        && !keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD)
                        && ((keymod.intersects(Mod::LALTMOD | Mod::RALTMOD)
                            && !keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD))
                            || (kde_safe_handoff
                                && keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD)
                                && !keymod.intersects(Mod::LALTMOD | Mod::RALTMOD)));
                    if !repeat
                        && let (Some(sess), Some(ph)) = (&active_session, &pending_handoff)
                        && handoff_mod_match
                    {
                        let decision = match keycode {
                            Some(Keycode::Y) => Some(true),
                            Some(Keycode::N) => Some(false),
                            _ => None,
                        };
                        if let Some(approve) = decision {
                            sess.respond_control_handoff(ph.request_id, approve, "");
                            pending_handoff = None;
                            ui_dirty = true;
                            continue;
                        }
                    }

                    // Dynamic user-customizable hotkeys (supports zero-conflict compositor coexistence)
                    if !repeat
                        && active_session.is_some()
                        && let Some(hk) = hotkey_matcher.match_action(keycode, keymod)
                    {
                        release_all_held_remote_inputs(
                            active_session.as_deref(),
                            &client_settings,
                            &mut sdl_pressed_hids,
                            &mut macos_pressed_hids,
                            &mut pressed_mouse_buttons,
                        );
                        pending_hotkeys.push(hk);
                        continue;
                    }

                    if !ui_blocks_host_input {
                        if let (Some(sess), Some(sc)) = (&active_session, scancode) {
                            sdl_pressed_hids.insert(sc as u16);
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
                    let was_held = scancode.is_some_and(|sc| sdl_pressed_hids.remove(&(sc as u16)));
                    if !ui_blocks_host_input || was_held {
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
                Event::TextInput { text, .. } if ui_blocks_host_input => {
                    egui_events.push(egui::Event::Text(text));
                }
                Event::MouseMotion {
                    window_id,
                    x,
                    y,
                    xrel,
                    yrel,
                    ..
                } => {
                    if window_id != primary_win_id {
                        if !ui_blocks_host_input
                            && let Some(sess) = &active_session
                            && let Some(sw) = secondary_windows
                                .iter()
                                .find(|sw| sw.window.id() == window_id)
                        {
                            let (ww, wh) = sw.window.size();
                            let (nx, ny) =
                                sw.renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                            sess.send_absolute_mouse(nx, ny, sw.display_id as u8);
                        }
                        continue;
                    }
                    pointer_in_window = true;
                    last_mouse_logical = (x, y);
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                        egui_events.push(egui::Event::PointerMoved(cursor_pos));
                    }
                    if can_send_host_input
                        && !pointer_over_hud
                        && let Some(sess) = &active_session
                    {
                        if !mouse_captured {
                            let suppress_hover = sess.host_platform
                                == prismlink_protocol::proto::PlatformOs::Android
                                && android_touch_swipe_mode
                                && !pressed_mouse_buttons.contains(&1);
                            if !suppress_hover {
                                let (ww, wh) = window.size();
                                let (nx, ny) =
                                    renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                                let did = sess.active_video_config.read().unwrap().display_id as u8;
                                sess.send_absolute_mouse(nx, ny, did);
                            }
                        } else if !sdl_mouse.should_ignore_warp_spike(xrel, yrel, Instant::now()) {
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
                    window_id,
                    x,
                    y,
                    mouse_btn,
                    ..
                } => {
                    if window_id != primary_win_id {
                        if !ui_blocks_host_input
                            && let (Some(sess), Some(btn)) = (
                                &active_session,
                                sdl_button_to_wire(
                                    mouse_btn,
                                    client_settings.input.swap_mouse_buttons,
                                ),
                            )
                            && let Some(sw) = secondary_windows
                                .iter()
                                .find(|sw| sw.window.id() == window_id)
                        {
                            let (ww, wh) = sw.window.size();
                            let (nx, ny) =
                                sw.renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                            sess.send_absolute_mouse(nx, ny, sw.display_id as u8);
                            pressed_mouse_buttons.insert(btn);
                            sess.send_discrete(DiscreteEventKind::MouseButton {
                                button: btn,
                                pressed: true,
                            });
                        }
                        continue;
                    }
                    window_focused = true;
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                    }
                    if can_send_host_input && !pointer_over_hud {
                        if let (Some(sess), Some(btn)) = (
                            &active_session,
                            sdl_button_to_wire(mouse_btn, client_settings.input.swap_mouse_buttons),
                        ) {
                            if !mouse_captured {
                                let (ww, wh) = window.size();
                                let (nx, ny) =
                                    renderer.map_logical_point_to_video_norm(x, y, ww, wh);
                                let did = sess.active_video_config.read().unwrap().display_id as u8;
                                sess.send_absolute_mouse(nx, ny, did);
                            }
                            pressed_mouse_buttons.insert(btn);
                            sess.send_discrete(DiscreteEventKind::MouseButton {
                                button: btn,
                                pressed: true,
                            });
                        }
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
                    window_id,
                    x,
                    y,
                    mouse_btn,
                    ..
                } => {
                    let wire_btn =
                        sdl_button_to_wire(mouse_btn, client_settings.input.swap_mouse_buttons);
                    let was_held = wire_btn.is_some_and(|b| pressed_mouse_buttons.remove(&b));
                    if window_id != primary_win_id {
                        if (!ui_blocks_host_input || was_held)
                            && let (Some(sess), Some(btn)) = (&active_session, wire_btn)
                        {
                            sess.send_discrete(DiscreteEventKind::MouseButton {
                                button: btn,
                                pressed: false,
                            });
                        }
                        continue;
                    }
                    if !mouse_captured {
                        cursor_pos = egui::pos2(x * egui_scale_x, y * egui_scale_y);
                    }
                    if (can_send_host_input && !pointer_over_hud) || was_held {
                        if let (Some(sess), Some(btn)) = (&active_session, wire_btn) {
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
                Event::MouseWheel {
                    window_id, x, y, ..
                } => {
                    let on_secondary = secondary_windows
                        .iter()
                        .any(|sw| sw.window.id() == window_id);
                    if (can_send_host_input && !pointer_over_hud)
                        || (on_secondary && !view_only && !host_forces_view_only)
                    {
                        if let Some(sess) = &active_session
                            && let Some((dx, dy)) = scroll_acc.accumulate(
                                x,
                                y,
                                Instant::now(),
                                client_settings.input.reverse_scroll,
                                client_settings.input.scroll_sensitivity_percent,
                                sess.supports_high_res_scroll(),
                            )
                        {
                            sess.send_scroll(dx, dy);
                        }
                    } else if window_id == primary_win_id {
                        egui_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(x, y),
                            modifiers: egui_modifiers,
                        });
                    }
                }
                Event::DropFile { filename, .. } => {
                    if active_session.is_some() && !files_allowed {
                        capture_status = Some(ui::files_unavailable(hud_locale.is_zh()).into());
                        ui_dirty = true;
                    } else if let Some(sess) = &active_session {
                        let path = PathBuf::from(&filename);
                        let rate = client_settings.file_transfer.rate_limit_mbps;
                        if path.is_dir() {
                            match sess.send_folder_recursive(path.clone(), String::new(), rate) {
                                Ok(ids) => {
                                    capture_status =
                                        Some(ui::queued_folder(ids.len(), hud_locale.is_zh()));
                                }
                                Err(e) => {
                                    capture_status = Some(
                                        ui::transfer_reason(&e.to_string(), hud_locale.is_zh())
                                            .to_owned(),
                                    );
                                }
                            }
                        } else if path.is_file() {
                            sess.send_file(path.clone(), rate);
                            let name = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or(&filename);
                            capture_status = Some(if hud_locale.is_zh() {
                                format!("已加入上传队列 · {name}")
                            } else {
                                format!("Upload queued · {name}")
                            });
                        }
                        ui_dirty = true;
                    }
                }
                Event::ClipboardUpdate { .. } => {
                    clipboard_bridge.notify_os_clipboard_changed();
                }
                Event::FingerDown { x, y, .. } => {
                    if can_send_host_input
                        && !pointer_over_hud
                        && !client_settings.input.touchscreen_trackpad
                        && let Some(sess) = &active_session
                    {
                        let (ww, wh) = window.size();
                        let (nx, ny) = renderer.map_logical_point_to_video_norm(
                            x * ww as f32,
                            y * wh as f32,
                            ww,
                            wh,
                        );
                        let cur_display_id =
                            sess.active_video_config
                                .read()
                                .unwrap()
                                .display_id
                                .min(u32::from(u8::MAX)) as u8;
                        sess.send_absolute_mouse(nx, ny, cur_display_id);
                        sess.send_discrete(DiscreteEventKind::MouseButton {
                            button: 1,
                            pressed: true,
                        });
                    }
                }
                Event::FingerUp { x, y, .. } => {
                    if can_send_host_input
                        && !pointer_over_hud
                        && !client_settings.input.touchscreen_trackpad
                        && let Some(sess) = &active_session
                    {
                        let (ww, wh) = window.size();
                        let (nx, ny) = renderer.map_logical_point_to_video_norm(
                            x * ww as f32,
                            y * wh as f32,
                            ww,
                            wh,
                        );
                        let cur_display_id =
                            sess.active_video_config
                                .read()
                                .unwrap()
                                .display_id
                                .min(u32::from(u8::MAX)) as u8;
                        sess.send_absolute_mouse(nx, ny, cur_display_id);
                        sess.send_discrete(DiscreteEventKind::MouseButton {
                            button: 1,
                            pressed: false,
                        });
                    }
                }
                Event::FingerMotion { dx, dy, x, y, .. } => {
                    if can_send_host_input
                        && !pointer_over_hud
                        && let Some(sess) = &active_session
                    {
                        if client_settings.input.touchscreen_trackpad {
                            let rel_x = (dx * 1400.0).round().clamp(-32767.0, 32767.0) as i16;
                            let rel_y = (dy * 1400.0).round().clamp(-32767.0, 32767.0) as i16;
                            if rel_x != 0 || rel_y != 0 {
                                sess.send_relative_mouse(rel_x, rel_y);
                            }
                        } else {
                            let (ww, wh) = window.size();
                            let (nx, ny) = renderer.map_logical_point_to_video_norm(
                                x * ww as f32,
                                y * wh as f32,
                                ww,
                                wh,
                            );
                            let cur_display_id =
                                sess.active_video_config
                                    .read()
                                    .unwrap()
                                    .display_id
                                    .min(u32::from(u8::MAX)) as u8;
                            sess.send_absolute_mouse(nx, ny, cur_display_id);
                        }
                    }
                }
                _ => {}
            }
        }

        // Physical button reconciliation watchdog: if SDL3/OS ever drops a `MouseButtonUp`
        // across a relative-mode toggle or focus change, immediately release the stuck button
        // on the remote Host instead of letting the desktop/game hang.
        if !pressed_mouse_buttons.is_empty() {
            let ms = event_pump.mouse_state();
            let stale: Vec<u8> = pressed_mouse_buttons
                .iter()
                .copied()
                .filter(|&btn| {
                    !is_wire_button_held_in_sdl(btn, client_settings.input.swap_mouse_buttons, &ms)
                })
                .collect();
            for btn in stale {
                pressed_mouse_buttons.remove(&btn);
                if let Some(sess) = &active_session {
                    sess.send_discrete(DiscreteEventKind::MouseButton {
                        button: btn,
                        pressed: false,
                    });
                }
            }
        }

        // Drain selectively intercepted macOS system chords AFTER `event_pump.poll_iter()` so
        // SDL3 modifier press events (`Cmd`/`Ctrl`) from `FlagsChanged` are always sent to the
        // remote Host BEFORE the intercepted chord key (`Space`/`Tab`) in the same frame!
        for ev in macos_key_grab.try_drain() {
            match ev {
                CapturedMacEvent::Key { hid_usage, pressed } => {
                    let was_held = !pressed && macos_pressed_hids.remove(&hid_usage);
                    if (can_send_host_keyboard || was_held)
                        && let Some(sess) = &active_session
                    {
                        if pressed {
                            macos_pressed_hids.insert(hid_usage);
                        }
                        sess.send_discrete(DiscreteEventKind::Key {
                            hid_usage: remap_hid_for_input_settings(hid_usage, &client_settings),
                            pressed,
                        });
                    }
                }
                CapturedMacEvent::Ptt(held) => {
                    ptt_held = held;
                }
                CapturedMacEvent::Hotkey(action) => {
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    pending_hotkeys.push(action);
                    ui_dirty = true;
                }
            }
        }

        for hk in pending_hotkeys.drain(..) {
            ui_dirty = true;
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
                HotkeyAction::ToggleHudVisibility => {
                    if osd_mode == OsdDisplayMode::Hidden {
                        osd_mode = match compact_hud_mode {
                            OsdDisplayMode::StatusDot
                            | OsdDisplayMode::MicroPill
                            | OsdDisplayMode::DetailedBar => compact_hud_mode,
                            _ => OsdDisplayMode::MicroPill,
                        };
                    } else {
                        osd_mode = OsdDisplayMode::Hidden;
                        if !hud_hide_hint_shown {
                            hud_hide_hint_shown = true;
                            let chord = client_settings
                                .hotkeys
                                .toggle_hud_visibility
                                .display_label();
                            let zh = hud_locale.is_zh();
                            active_toast = Some(ClientHudToast::new(
                                if zh {
                                    "悬浮球 HUD 已隐藏".to_owned()
                                } else {
                                    "Floating HUD Hidden".to_owned()
                                },
                                if zh {
                                    format!("随时按 {chord} 重新显示悬浮球")
                                } else {
                                    format!("Press {chord} anytime to show the HUD again")
                                },
                                false,
                                &client_settings.notifications,
                            ));
                        }
                    }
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
                        && !host_forces_view_only
                    {
                        let next_locked = !sdl_mouse.desired_relative;
                        sdl_mouse.set_desired(next_locked);
                        if client_settings.input.mouse_mode == MouseMode::SmartHybrid {
                            smart_hybrid.on_manual_toggle(next_locked);
                        }
                        let zh = hud_locale.is_zh();
                        active_toast = Some(ClientHudToast::new(
                            if next_locked {
                                if zh {
                                    "游戏鼠标模式（独占锁鼠）".to_owned()
                                } else {
                                    "Game Mouse Mode (Locked)".to_owned()
                                }
                            } else if zh {
                                "办公鼠标模式（绝对定位）".to_owned()
                            } else {
                                "Office Mouse Mode (Absolute)".to_owned()
                            },
                            if next_locked {
                                if zh {
                                    "已启用相对原始位移，适合 FPS / 3D 视角游戏".to_owned()
                                } else {
                                    "Raw relative motion locked for FPS / 3D camera control"
                                        .to_owned()
                                }
                            } else if zh {
                                "已恢复 1:1 绝对定位，可直接操作桌面与悬浮窗".to_owned()
                            } else {
                                "1:1 absolute pointer active for desktop & HUD interaction"
                                    .to_owned()
                            },
                            false,
                            &client_settings.notifications,
                        ));
                    }
                }
                HotkeyAction::ShowLauncher => {
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    sdl_mouse.force_release(
                        &sdl,
                        &mut window,
                        Some(&mut egui_events),
                        Some(&mut cursor_pos),
                    );
                    if client_settings.input.mouse_mode == MouseMode::SmartHybrid {
                        smart_hybrid.on_manual_toggle(false);
                    }
                    macos_key_grab.set_active(false);
                    if is_fullscreen {
                        is_fullscreen = false;
                        apply_window_display_and_mode(
                            &mut window,
                            &local_sdl_displays,
                            active_local_display_idx,
                            DisplayWindowMode::Windowed,
                        );
                    }
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::ShowLauncher);
                    } else {
                        osd_mode = OsdDisplayMode::ExpandedControlCenter;
                    }
                }
                HotkeyAction::ToggleClipboard => {
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    sdl_mouse.force_release(
                        &sdl,
                        &mut window,
                        Some(&mut egui_events),
                        Some(&mut cursor_pos),
                    );
                    if client_settings.input.mouse_mode == MouseMode::SmartHybrid {
                        smart_hybrid.on_manual_toggle(false);
                    }
                    macos_key_grab.set_active(false);
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::ShowClipboard);
                    }
                }
                HotkeyAction::ToggleFullscreen => {
                    is_fullscreen = !is_fullscreen;
                    local_sdl_displays = enumerate_local_sdl_displays(&video);
                    local_displays_hud = local_displays_to_hud_items(&local_sdl_displays);
                    let target_mode = if is_fullscreen {
                        fullscreen_pref_mode
                    } else {
                        DisplayWindowMode::Windowed
                    };
                    apply_window_display_and_mode(
                        &mut window,
                        &local_sdl_displays,
                        active_local_display_idx,
                        target_mode,
                    );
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
                        let count = sess.negotiated.displays.len().max(1) as u32;
                        let cur = sess.active_video_config.read().unwrap().display_id;
                        let next_id = sess
                            .negotiated
                            .displays
                            .iter()
                            .position(|d| d.display_id == cur)
                            .map(|i| {
                                sess.negotiated.displays[(i + 1) % sess.negotiated.displays.len()]
                                    .display_id
                            })
                            .unwrap_or_else(|| cur.wrapping_add(1) % count);
                        sess.switch_display(next_id);
                        sess.active_video_config.write().unwrap().display_id = next_id;
                    }
                }
                HotkeyAction::ForceIdr => {
                    if let Some(sess) = &active_session {
                        sess.request_idr("user-hotkey-force-idr");
                    }
                }
                HotkeyAction::ToggleShortcutPassthrough => {
                    shortcut_passthrough_paused = !shortcut_passthrough_paused;
                    let zh = hud_locale.is_zh();
                    active_toast = Some(ClientHudToast::new(
                        if shortcut_passthrough_paused {
                            if zh {
                                "已暂停系统热键透传".to_owned()
                            } else {
                                "System Shortcut Capture Paused".to_owned()
                            }
                        } else if zh {
                            "已恢复系统热键透传".to_owned()
                        } else {
                            "System Shortcut Capture Resumed".to_owned()
                        },
                        if shortcut_passthrough_paused {
                            if zh {
                                "Cmd/Win+Space、Alt/Cmd+Tab 等热键现将由本机系统响应".to_owned()
                            } else {
                                "OS shortcuts like Cmd/Win+Space and Alt/Cmd+Tab now stay local"
                                    .to_owned()
                            }
                        } else if zh {
                            "系统热键将重新直传至远端主机".to_owned()
                        } else {
                            "System shortcuts will be forwarded to the remote host".to_owned()
                        },
                        false,
                        &client_settings.notifications,
                    ));
                    ui_dirty = true;
                }
                HotkeyAction::Disconnect => {
                    macos_key_grab.set_active(false);
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    if let Some(job) = inflight_connect.take() {
                        job.handle.abort();
                    }
                    secondary_windows.clear();
                    privacy_black_screen = false;
                    file_browser.open = false;
                    chat_ui.open = false;
                    whiteboard_ui.active = false;
                    recording_started_at = None;
                    camera_pumper.stop(active_session.as_deref());
                    pending_handoff = None;
                    prev_control_role = None;
                    smart_hybrid.reset();
                    current_decoder_codec = None;
                    expect_non_retryable_disconnect = false;
                    disconnect_session(
                        &mut active_session,
                        &mut active_decoder,
                        &mut renderer,
                        &mut audio_rt,
                        &mut clipboard_bridge,
                        &mut voice_typing,
                        &mut active_virtual_display_id,
                        &sdl,
                        &mut window,
                        &mut sdl_mouse,
                    );
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::Disconnected {
                            reason: "hotkey_disconnect".into(),
                        });
                        break 'main_loop;
                    }
                }
            }
        }

        // Poll attached SDL3 gamepads (buttons, sticks, triggers, 6-axis IMU) & apply downlink haptics
        if let Some(sess) = &active_session {
            // Sync live Host-confirmed virtual display ID (replaces hardcoded `Some(1)` bug!)
            if let Some(confirmed_vd) = *sess.active_virtual_display_id.read().unwrap() {
                active_virtual_display_id = Some(confirmed_vd);
            } else if active_virtual_display_id.is_some()
                && sess.active_virtual_display_id.read().unwrap().is_none()
            {
                active_virtual_display_id = None;
                ui_dirty = true;
            }
            if let Some(mgr) = &mut gamepad_mgr {
                if gamepad_session != Some(sess.session_id) {
                    gamepad_session = Some(sess.session_id);
                    mgr.suspend_start(&mut gamepad_start_hold);
                    gamepad_mouse_mode = false;
                    gamepad_forwarding = false;
                    for pad in mgr.slots.iter_mut().flatten() {
                        pad.clear_history();
                    }
                }
                let allow_gp = !local_input_paused
                    && access.gamepad
                    && (window_focused || client_settings.input.gamepad_background_input);
                if !access.keyboard_mouse || !client_settings.input.gamepad_start_mouse_mode {
                    gamepad_mouse_mode = false;
                }
                if allow_gp {
                    if last_gamepad_poll.elapsed() >= Duration::from_millis(3) {
                        last_gamepad_poll = Instant::now();
                        mgr.poll_and_send(
                            sess,
                            client_settings.input.gamepad_swap_ab_xy,
                            client_settings.input.gamepad_deadzone_percent.min(40) as u8,
                            client_settings.input.gamepad_gyro,
                            access.keyboard_mouse && client_settings.input.gamepad_start_mouse_mode,
                            &mut gamepad_mouse_mode,
                            &mut gamepad_start_hold,
                        );
                    }
                } else if gamepad_forwarding {
                    for (idx, slot) in mgr.slots.iter_mut().enumerate() {
                        if let Some(gp) = slot {
                            gp.neutralize(sess, idx as u8);
                        }
                    }
                }
                if !allow_gp {
                    // A modal or focus change is not a physical Start release.
                    mgr.suspend_start(&mut gamepad_start_hold);
                }
                gamepad_forwarding = allow_gp;
                while let Ok(hap) = sess.haptics_rx.try_recv() {
                    if allow_gp && client_settings.input.gamepad_rumble {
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

            // Sync live session + audio/mic parameters to the dedicated real-time audio thread
            // (zero lock acquisition on steady-state frames when parameters are unchanged).
            audio_rt.sync_state(
                Some(sess),
                AudioRtRuntimeParams {
                    muted: audio_muted,
                    mute_when_unfocused: client_settings.audio.mute_when_unfocused,
                    window_focused,
                    volume: audio_volume,
                    voice_mode,
                    ptt_held,
                    voice_typing_recording: voice_typing.recording,
                    input_gain_percent: client_settings.audio.input_gain_percent,
                    vad_threshold_db: client_settings.audio.vad_threshold_db,
                },
            );
            if audio_rt.take_asr_transcribing() {
                voice_typing.status = Some("Transcribing utterance locally...".to_owned());
                ui_dirty = true;
            }

            // Camera uplink synthetic / local pumper
            camera_pumper.tick(sess);

            // Drain bidirectional file transfer events for OSD & Launcher IPC
            while let Ok(fev) = sess.file_event_rx.try_recv() {
                ui_dirty = true;
                match fev {
                    ClientFileTransferEvent::PendingOffer {
                        transfer_id,
                        filename,
                        total_bytes,
                    } => {
                        if !pending_file_offers
                            .iter()
                            .any(|p| p.transfer_id == transfer_id)
                        {
                            pending_file_offers.push(PendingFileOfferUi {
                                transfer_id,
                                filename,
                                total_bytes,
                            });
                        }
                    }
                    ClientFileTransferEvent::Started {
                        transfer_id,
                        direction,
                        filename,
                        total_bytes,
                    } => {
                        ui::add_file_transfer(
                            &mut active_file_transfers,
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
                        if direction == "download" && file_browser.open {
                            file_browser.local_entries = scan_local_dir(&file_browser.local_dir);
                            ui_dirty = true;
                        } else if direction == "upload" && file_browser.open {
                            sess.list_remote_dir(file_browser.remote_path.clone());
                            file_browser.loading_remote = true;
                            ui_dirty = true;
                        }
                        if client_settings.notifications.enabled
                            && client_settings.notifications.notify_file_transfer
                        {
                            let (ntitle, nbody) = if hud_locale.is_zh() {
                                (
                                    "PrismLink · 文件传输完成".to_owned(),
                                    if direction == "download" {
                                        format!("已接收 {filename}")
                                    } else {
                                        format!("已发送 {filename}")
                                    },
                                )
                            } else {
                                (
                                    "PrismLink · File Transfer Complete".to_owned(),
                                    if direction == "download" {
                                        format!("Received {filename}")
                                    } else {
                                        format!("Sent {filename}")
                                    },
                                )
                            };
                            active_toast = Some(ClientHudToast::new(
                                ntitle.clone(),
                                nbody.clone(),
                                false,
                                &client_settings.notifications,
                            ));
                            send_client_os_notification(&ntitle, &nbody);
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
                        ui::fail_file_transfer(
                            &mut active_file_transfers,
                            &mut pending_file_offers,
                            transfer_id,
                            &direction,
                            &filename,
                            &reason,
                        );
                        let zh = hud_locale.is_zh();
                        let body = format!("{filename} · {}", ui::transfer_reason(&reason, zh));
                        file_browser.status = Some(body.clone());
                        if client_settings.notifications.enabled
                            && client_settings.notifications.notify_file_transfer
                            && !matches!(
                                reason.as_str(),
                                "cancelled by client" | "declined by user"
                            )
                        {
                            active_toast = Some(ClientHudToast::new(
                                if zh {
                                    "文件传输未完成"
                                } else {
                                    "File transfer interrupted"
                                }
                                .into(),
                                body,
                                false,
                                &client_settings.notifications,
                            ));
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

            // Drain dual-pane remote file browser responses (keyed cleanly on `resp.op`)
            while let Ok(resp) = sess.file_browser_rx.try_recv() {
                ui_dirty = true;
                file_browser.loading_remote = false;
                if resp.ok {
                    if !resp.root_label.is_empty() {
                        file_browser.remote_root_label = resp.root_label;
                    }
                    match resp.op {
                        ClientFileBrowserOp::List => {
                            file_browser.remote_path = resp.current_path;
                            file_browser.remote_entries = resp.entries;
                            file_browser.confirm_delete_path = None;
                            file_browser.status = None;
                        }
                        ClientFileBrowserOp::Download => {
                            file_browser.status =
                                Some(ui::queued_download(&resp.current_path, hud_locale.is_zh()));
                        }
                        ClientFileBrowserOp::Mkdir | ClientFileBrowserOp::Delete => {
                            file_browser.confirm_delete_path = None;
                            file_browser.status = Some(
                                if hud_locale.is_zh() {
                                    "操作成功"
                                } else {
                                    "Remote operation succeeded"
                                }
                                .to_owned(),
                            );
                            let cur = file_browser.remote_path.clone();
                            sess.list_remote_dir(cur);
                            file_browser.loading_remote = true;
                        }
                        ClientFileBrowserOp::Unspecified => {
                            if !resp.entries.is_empty() {
                                file_browser.remote_path = resp.current_path;
                                file_browser.remote_entries = resp.entries;
                                file_browser.status = None;
                            } else {
                                let cur = file_browser.remote_path.clone();
                                sess.list_remote_dir(cur);
                                file_browser.loading_remote = true;
                            }
                        }
                    }
                } else {
                    file_browser.confirm_delete_path = None;
                    file_browser.status = Some(if hud_locale.is_zh() {
                        format!("远端操作失败 · {}", ui::transfer_reason(&resp.error, true))
                    } else {
                        format!("Remote error: {}", resp.error)
                    });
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

            // Drain incoming Session / Meeting-Room Chat messages
            while let Ok(cmsg) = sess.chat_rx.try_recv() {
                if chat_ui.self_message_ids.contains(&cmsg.message_id)
                    || chat_ui
                        .messages
                        .iter()
                        .any(|m| m.message_id == cmsg.message_id)
                {
                    continue;
                }
                let notify_msg = !chat_ui.open
                    && client_settings.notifications.enabled
                    && client_settings.notifications.notify_chat;
                if notify_msg {
                    let sender = if cmsg.sender_name.trim().is_empty() {
                        sess.host_name.clone()
                    } else {
                        cmsg.sender_name.clone()
                    };
                    let preview: String = cmsg.text.chars().take(120).collect();
                    let ntitle = if hud_locale.is_zh() {
                        format!("来自 {sender} 的消息")
                    } else {
                        format!("Message from {sender}")
                    };
                    active_toast = Some(ClientHudToast::new(
                        ntitle.clone(),
                        preview.clone(),
                        true,
                        &client_settings.notifications,
                    ));
                    send_client_os_notification(&format!("PrismLink · {ntitle}"), &preview);
                }
                chat_ui.messages.push(cmsg);
                if chat_ui.messages.len() > 200 {
                    let excess = chat_ui.messages.len() - 200;
                    chat_ui.messages.drain(0..excess);
                }
                if !chat_ui.open {
                    chat_ui.unread_count = chat_ui.unread_count.saturating_add(1);
                }
                ui_dirty = true;
            }

            // Drain incoming Screen Annotation / Whiteboard events
            while let Ok(ann) = sess.annotation_rx.try_recv() {
                match ann.action {
                    ClientAnnotationAction::Stroke => {
                        let [a, r, g, b] = ann.color_argb.to_be_bytes();
                        let col = egui::Color32::from_rgba_unmultiplied(r, g, b, a.max(200));
                        if whiteboard_ui.strokes.len() >= 2000 {
                            whiteboard_ui.strokes.remove(0);
                        }
                        whiteboard_ui.strokes.push(WhiteboardStroke {
                            stroke_id: ann.stroke_id,
                            color: col,
                            width: ann.stroke_width.clamp(1.0, 24.0),
                            points: ann.points,
                        });
                    }
                    ClientAnnotationAction::Laser => {
                        if let Some(&pt) = ann.points.last() {
                            whiteboard_ui.laser_pos = Some((pt, Instant::now()));
                        }
                    }
                    ClientAnnotationAction::Undo => {
                        if ann.stroke_id > 0 {
                            whiteboard_ui
                                .strokes
                                .retain(|s| s.stroke_id != ann.stroke_id);
                        } else {
                            whiteboard_ui.strokes.pop();
                        }
                    }
                    ClientAnnotationAction::Clear => {
                        whiteboard_ui.strokes.clear();
                        whiteboard_ui.laser_pos = None;
                    }
                    ClientAnnotationAction::Unspecified => {}
                }
                ui_dirty = true;
            }

            // Drain incoming Control Handoff requests & results (Multi-Client Arbitration)
            if let Some(ph) = &pending_handoff
                && (Instant::now() >= ph.expires_at
                    || sess.control_state.read().unwrap().your_role == ClientControlRole::Observer)
            {
                pending_handoff = None;
                ui_dirty = true;
            }
            while let Ok(hev) = sess.control_handoff_rx.try_recv() {
                ui_dirty = true;
                match hev {
                    ClientControlHandoffEvent::IncomingRequest {
                        request_id,
                        requester_name,
                        reason,
                        timeout_secs,
                        ..
                    } => {
                        let now_h = Instant::now();
                        pending_handoff = Some(PendingHandoffUi {
                            request_id,
                            requester_name,
                            reason,
                            created_at: now_h,
                            expires_at: now_h + Duration::from_secs(u64::from(timeout_secs.max(5))),
                        });
                    }
                    ClientControlHandoffEvent::Result {
                        request_id,
                        approved,
                        new_controller_name,
                        reason,
                        ..
                    } => {
                        if pending_handoff
                            .as_ref()
                            .is_some_and(|p| p.request_id == request_id)
                        {
                            pending_handoff = None;
                        }
                        let zh = hud_locale.is_zh();
                        let (title, body) = if approved {
                            let cname = if new_controller_name.trim().is_empty() {
                                if zh {
                                    "其他客户端"
                                } else {
                                    "another client"
                                }
                            } else {
                                new_controller_name.as_str()
                            };
                            if zh {
                                (
                                    "控制权已更新".to_owned(),
                                    format!("当前由「{cname}」掌控远程操作"),
                                )
                            } else {
                                (
                                    "Control Transferred".to_owned(),
                                    format!("{cname} is now the active controller"),
                                )
                            }
                        } else if zh {
                            (
                                "控制权请求未通过".to_owned(),
                                if reason.trim().is_empty() {
                                    "当前控制端拒绝了接管请求或已超时".to_owned()
                                } else {
                                    reason
                                },
                            )
                        } else {
                            (
                                "Control Request Declined".to_owned(),
                                if reason.trim().is_empty() {
                                    "Active controller declined or request timed out".to_owned()
                                } else {
                                    reason
                                },
                            )
                        };
                        active_toast = Some(ClientHudToast::new(
                            title,
                            body,
                            false,
                            &client_settings.notifications,
                        ));
                    }
                }
            }

            // Detect live Observer <-> Controller role transitions (auto-promote on disconnect,
            // accepted handoff, or host hot-switch to Shared control mode) so input capture,
            // gamepads, and this client's preferred resolution/FPS/bitrate engage seamlessly!
            let live_role = sess.control_state.read().unwrap().your_role;
            if prev_control_role == Some(ClientControlRole::Observer)
                && live_role == ClientControlRole::Controller
            {
                let live_perms = *sess.session_permissions.read().unwrap();
                let want_rel = !view_only
                    && !live_perms.view_only
                    && live_perms.allow_keyboard_mouse
                    && client_settings.input.mouse_mode == MouseMode::RelativeGame;
                sdl_mouse.set_desired(want_rel);

                let local_specs: Vec<LocalDisplaySpec> =
                    local_sdl_displays.iter().map(|d| d.spec.clone()).collect();
                let (target_w, target_h, target_fps, constant_fps) =
                    resolve_video_targets_for_display(
                        &client_settings,
                        &local_specs,
                        active_local_display_idx,
                        cli.width,
                        cli.height,
                        cli.fps,
                    );
                let mut desired_vcfg = sess.active_video_config.read().unwrap().clone();
                let mut need_reconfig = false;
                if client_settings.video.resolution_mode == ResolutionMode::MatchClient {
                    let (pw, ph) = window.size_in_pixels();
                    let mw = pw.clamp(640, 7680) & !1;
                    let mh = ph.clamp(480, 4320) & !1;
                    if desired_vcfg.width != mw || desired_vcfg.height != mh {
                        desired_vcfg.width = mw;
                        desired_vcfg.height = mh;
                        need_reconfig = true;
                    }
                } else if target_w > 0
                    && target_h > 0
                    && (desired_vcfg.width != target_w || desired_vcfg.height != target_h)
                {
                    desired_vcfg.width = target_w;
                    desired_vcfg.height = target_h;
                    need_reconfig = true;
                }
                if target_fps > 0 && desired_vcfg.fps != target_fps {
                    desired_vcfg.fps = target_fps;
                    need_reconfig = true;
                }
                if desired_vcfg.constant_fps != constant_fps {
                    desired_vcfg.constant_fps = constant_fps;
                    need_reconfig = true;
                }
                let preferred_kbps = cli
                    .bitrate_kbps
                    .unwrap_or(client_settings.video.bitrate_kbps);
                if preferred_kbps >= 1_000 && desired_vcfg.target_bitrate_kbps != preferred_kbps {
                    desired_vcfg.target_bitrate_kbps = preferred_kbps;
                    need_reconfig = true;
                }
                if need_reconfig {
                    sess.reconfigure_stream(active_preset, desired_vcfg, None);
                }
                if let Some(mgr) = gamepad_mgr.as_ref() {
                    mgr.attach_all_to_session(sess);
                }
                if active_toast.is_none() {
                    let zh = hud_locale.is_zh();
                    active_toast = Some(ClientHudToast::new(
                        if zh {
                            "已接管远程控制权".to_owned()
                        } else {
                            "Control Acquired".to_owned()
                        },
                        if zh {
                            "键盘、鼠标与画面分辨率/刷新率已自动恢复为本机偏好".to_owned()
                        } else {
                            "Keyboard, mouse, and preferred resolution/FPS are now active"
                                .to_owned()
                        },
                        false,
                        &client_settings.notifications,
                    ));
                }
                ui_dirty = true;
                info!(
                    "Promoted from Observer to Controller: unlocked input and synced client video profile"
                );
            } else if prev_control_role == Some(ClientControlRole::Controller)
                && live_role == ClientControlRole::Observer
            {
                sdl_mouse.set_desired(false);
                ui_dirty = true;
            }
            prev_control_role = Some(live_role);

            // Drain Host broadcast stream config changes (hot-recreate decoder if controller switched codec)
            while let Ok(new_vcfg) = sess.active_stream_config_rx.try_recv() {
                if current_decoder_codec != Some(new_vcfg.codec) {
                    active_decoder = None;
                    match DecodeWorker::spawn(
                        sess,
                        new_vcfg.codec,
                        client_settings.video.decoder_mode,
                        renderer.wants_drm_prime(),
                    ) {
                        Ok(dec) => {
                            info!(
                                codec = ?new_vcfg.codec,
                                decoder = %dec.backend_name(),
                                "Recreated decoder after Host broadcast ActiveStreamConfigUpdate"
                            );
                            active_decoder = Some(dec);
                            current_decoder_codec = Some(new_vcfg.codec);
                            sess.request_idr("observer-codec-sync");
                        }
                        Err(e) => {
                            warn!(error = %e, codec = ?new_vcfg.codec, "Failed to recreate decoder for updated stream codec");
                        }
                    }
                    ui_dirty = true;
                }
            }

            // Drain Host cursor capture probes (coalescing bursts to ONLY the latest state per
            // frame) and evaluate the cooldown/click-deferred Smart Hybrid state machine.
            let mut latest_cs: Option<ClientCursorCaptureState> = None;
            while let Ok(cs) = sess.cursor_capture_rx.try_recv() {
                latest_cs = Some(cs);
            }
            if let Some(cs) = latest_cs {
                smart_hybrid.on_remote_probe(cs.pointer_locked_or_hidden);
            }
            if client_settings.input.mouse_mode == MouseMode::SmartHybrid
                && allow_relative
                && let Some(want_lock) = smart_hybrid.desired_auto_capture(
                    sdl_mouse.desired_relative,
                    Instant::now(),
                    !pressed_mouse_buttons.is_empty(),
                )
            {
                sdl_mouse.set_desired(want_lock);
                ui_dirty = true;
            }

            // Only expire requests still waiting for a frame. PNG compression may take longer.
            if screenshot_requested_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(4))
                && let Some(dec) = &active_decoder
                && let Ok(mut pending) = dec.screenshot_req.try_lock()
                && let Some(events) = pending.take()
            {
                let _ = events.send(CaptureEvent::ScreenshotCancelled);
            }
            // The result channel outlives a decoder replacement within this session.
            let captures: Vec<_> = capture_rx.try_iter().collect();
            for result in &captures {
                match result {
                    CaptureEvent::Recording(_) => {
                        if !active_decoder
                            .as_ref()
                            .is_some_and(DecodeWorker::is_recording)
                        {
                            sess.set_audio_recorder_tap(None);
                            recording_started_at = None;
                        }
                    }
                    _ => screenshot_requested_at = None,
                }
            }
            if let Some((title, body)) = CaptureEvent::notification(&captures, hud_locale.is_zh()) {
                capture_status = Some(format!("{title} · {body}"));
                active_toast = Some(ClientHudToast::new(
                    title,
                    body,
                    false,
                    &client_settings.notifications,
                ));
                ui_dirty = true;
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
        } else {
            audio_rt.sync_state(
                None,
                AudioRtRuntimeParams {
                    muted: audio_muted,
                    mute_when_unfocused: client_settings.audio.mute_when_unfocused,
                    window_focused,
                    volume: audio_volume,
                    voice_mode: VoiceInputMode::Muted,
                    ptt_held: false,
                    voice_typing_recording: false,
                    input_gain_percent: client_settings.audio.input_gain_percent,
                    vad_threshold_db: client_settings.audio.vad_threshold_db,
                },
            );
        }

        // Debounced `MatchClient` dynamic resolution synchronization (400ms after window resize/fullscreen)
        if let Some((deadline, rw, rh)) = match_client_resize_pending
            && Instant::now() >= deadline
        {
            match_client_resize_pending = None;
            if let Some(sess) = &active_session
                && client_settings.video.resolution_mode == ResolutionMode::MatchClient
            {
                let target_w = rw.clamp(640, 7680) & !1;
                let target_h = rh.clamp(480, 4320) & !1;
                let mut vcfg = sess.active_video_config.read().unwrap().clone();
                if vcfg.width != target_w || vcfg.height != target_h {
                    info!(
                        old_w = vcfg.width,
                        old_h = vcfg.height,
                        new_w = target_w,
                        new_h = target_h,
                        "MatchClient dynamic resolution sync triggered"
                    );
                    vcfg.width = target_w;
                    vcfg.height = target_h;
                    sess.reconfigure_stream(active_preset, vcfg, None);
                }
            }
        }

        // Render any newly decoded frames on concurrent secondary display windows
        for sw in &mut secondary_windows {
            if let Some((decoded, _)) = sw.decoder.take_latest_frame() {
                if let Err(e) = sw.renderer.upload_decoded_frame(decoded) {
                    warn!(stream_id = sw.stream_id, error = %e, "secondary window frame upload failed");
                } else {
                    sw.decoder.set_want_drm_prime(sw.renderer.wants_drm_prime());
                    sw.renderer.render_frame(None);
                }
            }
        }

        // Pop newest decoded video frame from the dedicated OS `prismlink-video-decode` thread
        let mut has_new_video_frame = false;
        if let (Some(sess), Some(dec)) = (&active_session, &active_decoder)
            && let Some((decoded, decoded_codec)) = dec.take_latest_frame()
        {
            let frame_w = decoded.width();
            let frame_h = decoded.height();
            let codec_lbl = format!("{decoded_codec:?}");
            let t_upload = Instant::now();
            if let Err(e) = renderer.upload_decoded_frame(decoded) {
                warn!(error = %e, "GPU video frame upload failed");
            } else {
                has_new_video_frame = true;
                // Auto-fit desktop window to portrait aspect once when first connecting to an Android Host
                if sess.host_platform == prismlink_protocol::proto::PlatformOs::Android
                    && android_autofit_session_id != Some(sess.session_id)
                {
                    android_autofit_session_id = Some(sess.session_id);
                    sdl_mouse.set_desired(false);
                    if !is_fullscreen && frame_h > frame_w {
                        let (vw, vh) = renderer.video_dimensions();
                        if vw > 0 && vh > 0 {
                            let max_h = window
                                .get_display()
                                .ok()
                                .and_then(|d| d.get_usable_bounds().ok())
                                .map(|r| ((r.height() as f32) * 0.84) as u32)
                                .unwrap_or(900)
                                .clamp(560, 1280);
                            let target_w = ((max_h as f32 * vw as f32 / vh as f32).round() as u32)
                                .clamp(360, 1280);
                            let _ = window.set_size(target_w, max_h);
                            let (pw, ph) = window.size_in_pixels();
                            renderer.resize(pw, ph);
                        }
                    }
                }
                // Propagate latched DMA-BUF fallback to decode thread so it skips av_hwframe_map
                dec.set_want_drm_prime(renderer.wants_drm_prime());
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

        // Install background-loaded system CJK font once ready (zero stall on first frame!)
        if let Some(cjk_defs) = cjk_font_loader.try_take_ready() {
            egui_ctx.set_fonts(cjk_defs);
            ui_dirty = true;
        }

        // Poll `--session-ipc` parent commands (Disconnect / SendFile / CancelFile / ToggleCamera / StdinEof)
        if let Some(bridge) = &ipc_bridge {
            while let Some(cmd) = bridge.try_recv() {
                match cmd {
                    IpcCommand::Disconnect | IpcCommand::Cancel | IpcCommand::StdinEof => {
                        macos_key_grab.set_active(false);
                        release_all_held_remote_inputs(
                            active_session.as_deref(),
                            &client_settings,
                            &mut sdl_pressed_hids,
                            &mut macos_pressed_hids,
                            &mut pressed_mouse_buttons,
                        );
                        secondary_windows.clear();
                        camera_pumper.stop(active_session.as_deref());
                        disconnect_session(
                            &mut active_session,
                            &mut active_decoder,
                            &mut renderer,
                            &mut audio_rt,
                            &mut clipboard_bridge,
                            &mut voice_typing,
                            &mut active_virtual_display_id,
                            &sdl,
                            &mut window,
                            &mut sdl_mouse,
                        );
                        IpcBridge::emit(&IpcEvent::Disconnected {
                            reason: "parent_closed".into(),
                        });
                        break 'main_loop;
                    }
                    IpcCommand::FocusWindow => {
                        window.restore();
                        window.raise();
                        window_focused = true;
                        ui_dirty = true;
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

        // Poll non-blocking async Dashboard discovery, WoL & connection futures
        if inflight_discovery.as_ref().is_some_and(|h| h.is_finished())
            && let Some(h) = inflight_discovery.take()
        {
            if let Ok(cards) = rt.block_on(h) {
                dashboard.host_cards = cards;
            }
            if dashboard
                .status_banner
                .as_deref()
                .is_some_and(|s| s == "Refreshing hosts...")
            {
                dashboard.status_banner = None;
            }
            ui_dirty = true;
        }
        if inflight_wol
            .as_ref()
            .is_some_and(|(_, _, h)| h.is_finished())
            && let Some((display_name, mac, h)) = inflight_wol.take()
        {
            match rt.block_on(h) {
                Ok(Ok(())) => {
                    dashboard.status_banner = Some(format!(
                        "Sent Wake-on-LAN magic packet to {display_name} ({})",
                        format_mac(mac)
                    ));
                }
                Ok(Err(e)) => {
                    dashboard.status_banner =
                        Some(format!("Wake-on-LAN failed for {display_name}: {e}"));
                }
                Err(e) => {
                    dashboard.status_banner =
                        Some(format!("Wake-on-LAN task failed for {display_name}: {e}"));
                }
            }
            ui_dirty = true;
        }
        if inflight_connect
            .as_ref()
            .is_some_and(|j| j.handle.is_finished())
            && let Some(job) = inflight_connect.take()
        {
            let outcome = rt
                .block_on(job.handle)
                .unwrap_or_else(|e| Err(ClientError::Config(format!("connect task failed: {e}"))));
            apply_connect_outcome(
                outcome,
                job.opts,
                job.origin,
                client_settings.video.decoder_mode,
                renderer.wants_drm_prime(),
                &mut dashboard,
                &mut known_hosts,
                &known_hosts_path,
                &mut active_session,
                &mut active_decoder,
                &mut pending_connect_opts,
                &mut active_preset,
                &mut last_connected_opts,
                gamepad_mgr.as_ref(),
                &mut camera_pumper,
                &mut window,
                &client_settings,
                view_only,
                cli.camera_test_pattern,
                &mut sdl_mouse,
                &mut osd_mode,
                &mut current_decoder_codec,
            );
            ui_dirty = true;
        }

        // Detect stream loss: distinguish graceful non-retryable Host shutdown/stop/kick from
        // unexpected network drops so powered-off hosts disconnect immediately without retry loops!
        if active_session.as_ref().is_some_and(|s| s.is_disconnected()) {
            let lost_host_name = active_session
                .as_ref()
                .map(|s| s.host_name.clone())
                .unwrap_or_else(|| "Host".to_owned());
            let resume_creds = active_session.as_ref().map(|s| s.resume_credentials());
            let disconnect_info = active_session.as_ref().and_then(|s| s.disconnect_reason());
            let skip_reconnect = expect_non_retryable_disconnect
                || disconnect_info.as_ref().is_some_and(|r| !r.allow_reconnect);
            expect_non_retryable_disconnect = false;
            pending_handoff = None;
            prev_control_role = None;
            smart_hybrid.reset();
            current_decoder_codec = None;
            warn!(
                host = %lost_host_name,
                graceful_no_retry = skip_reconnect,
                reason = ?disconnect_info.as_ref().map(|r| &r.code),
                "Stream disconnect detected"
            );
            secondary_windows.clear();
            privacy_black_screen = false;
            file_browser.open = false;
            chat_ui.open = false;
            whiteboard_ui.active = false;
            recording_started_at = None;
            camera_pumper.stop(active_session.as_deref());
            disconnect_session(
                &mut active_session,
                &mut active_decoder,
                &mut renderer,
                &mut audio_rt,
                &mut clipboard_bridge,
                &mut voice_typing,
                &mut active_virtual_display_id,
                &sdl,
                &mut window,
                &mut sdl_mouse,
            );
            if skip_reconnect {
                let reason_code = disconnect_info
                    .as_ref()
                    .map(|r| r.code.clone())
                    .unwrap_or_else(|| "host_shutting_down".to_owned());
                let zh = hud_locale.is_zh();
                let (ntitle, nbody) = match reason_code.as_str() {
                    "host_shutting_down" => {
                        if zh {
                            (
                                "PrismLink · 远程主机正在关机".to_owned(),
                                format!("{lost_host_name} 正在关机或休眠，已自动断开连接"),
                            )
                        } else {
                            (
                                "PrismLink · Host Shutting Down".to_owned(),
                                format!(
                                    "{lost_host_name} is shutting down; disconnected automatically"
                                ),
                            )
                        }
                    }
                    "host_stopped" => {
                        if zh {
                            (
                                "PrismLink · 远程主机服务已停止".to_owned(),
                                format!("{lost_host_name} 的被控服务已停止，已自动断开连接"),
                            )
                        } else {
                            (
                                "PrismLink · Host Service Stopped".to_owned(),
                                format!("{lost_host_name} host service stopped; disconnected"),
                            )
                        }
                    }
                    "kicked_by_admin" => {
                        if zh {
                            (
                                "PrismLink · 会话已被断开".to_owned(),
                                format!("{lost_host_name} 管理员已结束此次远程会话"),
                            )
                        } else {
                            (
                                "PrismLink · Disconnected by Host".to_owned(),
                                format!("Session ended by {lost_host_name} administrator"),
                            )
                        }
                    }
                    _ => {
                        let detail = disconnect_info
                            .as_ref()
                            .map(|r| r.detail.as_str())
                            .filter(|d| !d.is_empty())
                            .unwrap_or("Host ended the session");
                        if zh {
                            (
                                "PrismLink · 远程会话已结束".to_owned(),
                                format!("{lost_host_name}：{detail}"),
                            )
                        } else {
                            (
                                "PrismLink · Session Ended".to_owned(),
                                format!("{lost_host_name}: {detail}"),
                            )
                        }
                    }
                };
                if client_settings.notifications.enabled
                    && client_settings.notifications.notify_disconnect
                {
                    send_client_os_notification(&ntitle, &nbody);
                }
                if ipc_bridge.is_some() {
                    IpcBridge::emit(&IpcEvent::Disconnected {
                        reason: reason_code,
                    });
                    break 'main_loop;
                } else {
                    dashboard.status_banner = Some(nbody);
                    ui_dirty = true;
                }
            } else {
                if client_settings.notifications.enabled
                    && client_settings.notifications.notify_disconnect
                {
                    let (ntitle, nbody) = if hud_locale.is_zh() {
                        (
                            "PrismLink · 连接意外断开".to_owned(),
                            format!("与 {lost_host_name} 的串流连接已中断"),
                        )
                    } else {
                        (
                            "PrismLink · Connection Lost".to_owned(),
                            format!("Streaming session to {lost_host_name} was interrupted"),
                        )
                    };
                    send_client_os_notification(&ntitle, &nbody);
                }
                if client_settings.session.auto_reconnect
                    && let Some(mut opts) = last_connected_opts.clone()
                {
                    if let Some((rsid, rtok)) = resume_creds {
                        opts.resume_session_id = rsid;
                        opts.resume_token = rtok;
                    }
                    let base_secs =
                        u64::from(client_settings.session.reconnect_interval_secs.clamp(1, 30));
                    let max_attempts = client_settings.session.reconnect_max_attempts.clamp(1, 20);
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::Reconnecting {
                            host_name: lost_host_name.clone(),
                            attempt: 1,
                            max_attempts,
                            retry_in_secs: base_secs as u32,
                        });
                    }
                    reconnect_state = Some(ReconnectController {
                        opts,
                        host_name: lost_host_name,
                        attempt: 1,
                        max_attempts,
                        base_interval_secs: base_secs,
                        next_retry_at: Instant::now() + Duration::from_secs(base_secs),
                        last_error: None,
                        last_tick_secs: base_secs as u32,
                        inflight: None,
                    });
                    ui_dirty = true;
                } else if ipc_bridge.is_some() {
                    IpcBridge::emit(&IpcEvent::Disconnected {
                        reason: "connection_lost".into(),
                    });
                    break 'main_loop;
                } else {
                    dashboard.status_banner = Some(format!("Connection lost to {lost_host_name}"));
                    ui_dirty = true;
                }
            }
        }

        // Drive active auto-reconnect exponential backoff timer (strictly non-blocking async task!)
        if active_session.is_none()
            && let Some(rc) = &mut reconnect_state
        {
            let rem_secs = rc
                .next_retry_at
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil() as u32;
            if rem_secs != rc.last_tick_secs {
                rc.last_tick_secs = rem_secs;
                ui_dirty = true;
            }
            if rc.inflight.is_none() && Instant::now() >= rc.next_retry_at {
                info!(
                    host = %rc.host_name,
                    attempt = rc.attempt,
                    max_attempts = rc.max_attempts,
                    "Attempting automatic stream reconnect (async)"
                );
                let id_clone = client_identity.clone();
                let opts_clone = rc.opts.clone();
                let (progress_tx, progress) = tokio::sync::mpsc::unbounded_channel();
                rc.inflight = Some(ReconnectAttempt {
                    handle: rt.spawn(async move {
                        connect_to_host_with_progress(&id_clone, opts_clone, Some(progress_tx))
                            .await
                    }),
                    progress,
                    awaiting_approval: false,
                });
                ui_dirty = true;
            }
            if let Some(attempt) = &mut rc.inflight
                && let Ok(ConnectProgressEvent::PendingApproval { .. }) =
                    attempt.progress.try_recv()
            {
                attempt.awaiting_approval = true;
                ui_dirty = true;
            }
            let finished = rc
                .inflight
                .as_ref()
                .is_some_and(|job| job.handle.is_finished());
            if finished && let Some(job) = rc.inflight.take() {
                let join_res = rt.block_on(job.handle).unwrap_or_else(|e| {
                    Err(ClientError::Config(format!("reconnect task failed: {e}")))
                });
                match join_res {
                    Ok(ConnectOutcome::Connected(sess)) => {
                        match DecodeWorker::spawn(
                            &sess,
                            sess.negotiated_codec,
                            client_settings.video.decoder_mode,
                            renderer.wants_drm_prime(),
                        ) {
                            Ok(dec) => {
                                sess.apply_audio_dsp_config(settings_to_dsp_config(
                                    &client_settings,
                                ));
                                if let Some(mgr) = gamepad_mgr.as_ref() {
                                    mgr.attach_all_to_session(&sess);
                                }
                                if client_settings.camera.enabled || cli.camera_test_pattern {
                                    camera_pumper.start(
                                        &sess,
                                        &client_settings.camera.device,
                                        client_settings.camera.width,
                                        client_settings.camera.height,
                                        client_settings.camera.fps,
                                    );
                                }
                                sync_match_client_if_enabled(
                                    &sess,
                                    &window,
                                    &client_settings,
                                    active_preset,
                                );
                                let reconnected_host = sess.host_name.clone();
                                let _ =
                                    window.set_title(&format!("PrismLink — {reconnected_host}"));
                                current_decoder_codec = Some(sess.negotiated_codec);
                                active_decoder = Some(dec);
                                prev_control_role =
                                    Some(sess.control_state.read().unwrap().your_role);
                                active_session = Some(Arc::from(sess));
                                reconnect_state = None;
                                smart_hybrid.reset();
                                sdl_mouse.set_desired(
                                    !view_only
                                        && client_settings.input.mouse_mode
                                            == MouseMode::RelativeGame,
                                );
                                if ipc_bridge.is_some() {
                                    IpcBridge::emit(&IpcEvent::Reconnected {
                                        host_name: reconnected_host,
                                    });
                                }
                                ui_dirty = true;
                                info!("Automatic stream reconnect succeeded");
                            }
                            Err(e) => {
                                sess.disconnect();
                                rc.last_error = Some(format!("Decoder init failed: {e}"));
                                rc.attempt += 1;
                                if rc.attempt > rc.max_attempts {
                                    let host = rc.host_name.clone();
                                    reconnect_state = None;
                                    dashboard.status_banner =
                                        Some(format!("Reconnect failed for {host}: {e}"));
                                    if ipc_bridge.is_some() {
                                        IpcBridge::emit(&IpcEvent::Disconnected {
                                            reason: "reconnect_exhausted".into(),
                                        });
                                        break 'main_loop;
                                    }
                                } else {
                                    let backoff = rc
                                        .base_interval_secs
                                        .saturating_mul(
                                            1u64 << (rc.attempt.saturating_sub(1).min(4)),
                                        )
                                        .min(30);
                                    rc.next_retry_at =
                                        Instant::now() + Duration::from_secs(backoff);
                                    rc.last_tick_secs = backoff as u32;
                                    if ipc_bridge.is_some() {
                                        IpcBridge::emit(&IpcEvent::Reconnecting {
                                            host_name: rc.host_name.clone(),
                                            attempt: rc.attempt,
                                            max_attempts: rc.max_attempts,
                                            retry_in_secs: backoff as u32,
                                        });
                                    }
                                }
                                ui_dirty = true;
                            }
                        }
                    }
                    Ok(ConnectOutcome::PinRequired { .. }) => {
                        let host = rc.host_name.clone();
                        reconnect_state = None;
                        dashboard.status_banner =
                            Some(format!("Reconnect requires PIN for {host}"));
                        if ipc_bridge.is_some() {
                            IpcBridge::emit(&IpcEvent::Disconnected {
                                reason: "pin_required".into(),
                            });
                            break 'main_loop;
                        }
                        ui_dirty = true;
                    }
                    Err(ClientError::ApprovalDenied(reason)) => {
                        // A host decision ends this reconnect, including future retries.
                        reconnect_state = None;
                        if ipc_bridge.is_some() {
                            IpcBridge::emit(&IpcEvent::ApprovalDenied { reason });
                            break 'main_loop;
                        }
                        dashboard.status_banner = Some(if hud_locale.is_zh() {
                            format!("主机拒绝了重连：{reason}")
                        } else {
                            format!("Host declined reconnection: {reason}")
                        });
                        ui_dirty = true;
                    }
                    Err(e) => {
                        rc.last_error = Some(e.to_string());
                        rc.attempt += 1;
                        if rc.attempt > rc.max_attempts {
                            let host = rc.host_name.clone();
                            reconnect_state = None;
                            dashboard.status_banner =
                                Some(format!("Auto-reconnect exhausted for {host}: {e}"));
                            if ipc_bridge.is_some() {
                                IpcBridge::emit(&IpcEvent::Disconnected {
                                    reason: "reconnect_exhausted".into(),
                                });
                                break 'main_loop;
                            }
                        } else {
                            let backoff = rc
                                .base_interval_secs
                                .saturating_mul(1u64 << (rc.attempt.saturating_sub(1).min(4)))
                                .min(30);
                            rc.next_retry_at = Instant::now() + Duration::from_secs(backoff);
                            rc.last_tick_secs = backoff as u32;
                            if ipc_bridge.is_some() {
                                IpcBridge::emit(&IpcEvent::Reconnecting {
                                    host_name: rc.host_name.clone(),
                                    attempt: rc.attempt,
                                    max_attempts: rc.max_attempts,
                                    retry_in_secs: backoff as u32,
                                });
                            }
                        }
                        ui_dirty = true;
                    }
                }
            }
        }

        // 4s no-first-frame watchdog:
        // If control TCP succeeded but 0 video UDP packets arrive within 4 seconds and a Relay
        // server is configured (and we are not already on RelayTunnel), automatically switch
        // to RelayTunnel once instead of leaving the user staring at a silent black screen.
        let mut auto_relay_switch_opts: Option<(ConnectOptions, String)> = None;
        if let Some(sess) = &active_session
            && !renderer.has_video_frame()
        {
            let elapsed = sess.elapsed_since_start();
            let udp_rx = sess.udp_rx_packets();
            let link_kind = sess.telemetry.read().unwrap().link_kind;
            if elapsed >= Duration::from_secs(4)
                && udp_rx == 0
                && !auto_relay_attempted_for_session
                && link_kind != LinkProfileKind::RelayTunnel
                && client_settings
                    .session
                    .relay_server
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                && let Some(mut relay_opts) = last_connected_opts.clone()
            {
                auto_relay_attempted_for_session = true;
                relay_opts.candidates.clear();
                relay_opts.expected_host_id = Some(sess.host_id);
                relay_opts.relay_server = client_settings.session.relay_server.clone();
                relay_opts.relay_key = client_settings.session.relay_key.clone();
                auto_relay_switch_opts = Some((relay_opts, sess.host_name.clone()));
            }
        }
        if let Some((relay_opts, host_name)) = auto_relay_switch_opts {
            warn!(
                host = %host_name,
                "No video UDP packets received within 4s; automatically falling back to Relay tunnel"
            );
            disconnect_session(
                &mut active_session,
                &mut active_decoder,
                &mut renderer,
                &mut audio_rt,
                &mut clipboard_bridge,
                &mut voice_typing,
                &mut active_virtual_display_id,
                &sdl,
                &mut window,
                &mut sdl_mouse,
            );
            if ipc_bridge.is_some() {
                IpcBridge::emit(&IpcEvent::Reconnecting {
                    host_name: host_name.clone(),
                    attempt: 1,
                    max_attempts: 3,
                    retry_in_secs: 0,
                });
            }
            reconnect_state = Some(ReconnectController {
                opts: relay_opts,
                host_name,
                attempt: 1,
                max_attempts: 3,
                base_interval_secs: 2,
                next_retry_at: Instant::now(),
                last_error: Some(if hud_locale.is_zh() {
                    "直连 UDP 无响应（4 秒 0 收包），正在自动切换中继链路".to_owned()
                } else {
                    "Direct UDP received 0 packets in 4s; switching to Relay tunnel".to_owned()
                }),
                last_tick_secs: 0,
                inflight: None,
            });
            ui_dirty = true;
        }

        // A standalone player can return to the dashboard and open a different Host.
        // A pending reconnect still belongs to the same session, including its chat draft.
        let showing_session = active_session.is_some() || reconnect_state.is_some();
        if session_ui_active && !showing_session {
            ui::clear_session_panels(
                &mut chat_ui,
                &mut file_browser,
                &mut active_file_transfers,
                &mut pending_file_offers,
            );
            active_toast = None;
            capture_status = None;
            (capture_tx, capture_rx) = mpsc::channel();
            screenshot_requested_at = None;
            ui_dirty = true;
        }
        session_ui_active = showing_session;

        // Zero performance regression & Event-Driven Render Gate:
        // - When streaming with `OsdDisplayMode::Hidden`, Voice Typing closed, and no pending file prompt,
        //   SKIP egui layout & paint completely!
        // - Only present a swapchain frame when a new decoded video frame arrived, UI input changed,
        //   or the 200ms HUD telemetry refresh timer elapsed (eliminates 1000-2000 FPS idle GPU spin!).
        if let Some(toast) = &mut active_toast {
            let tick_now = Instant::now();
            let dt = tick_now.saturating_duration_since(toast.last_tick);
            toast.last_tick = tick_now;
            if !toast.hovered
                && let Some(rem) = &mut toast.remaining
            {
                if *rem <= dt {
                    active_toast = None;
                    ui_dirty = true;
                } else {
                    *rem = rem.saturating_sub(dt);
                }
            }
        }
        let show_no_video_overlay = active_session.as_ref().is_some_and(|sess| {
            !renderer.has_video_frame() && sess.elapsed_since_start() >= Duration::from_secs(4)
        });
        let needs_egui = active_session.is_none()
            || show_no_video_overlay
            || osd_mode != OsdDisplayMode::Hidden
            || voice_typing.open
            || file_browser.open
            || chat_ui.open
            || active_toast.is_some()
            || pending_handoff.is_some()
            || whiteboard_ui.active
            || !whiteboard_ui.strokes.is_empty()
            || whiteboard_ui.laser_pos.is_some()
            || reconnect_state.is_some()
            || !pending_file_offers.is_empty();
        if !egui_events.is_empty() {
            ui_dirty = true;
        }
        // Forward live Host permission mutations over `--session-ipc` even when the in-stream
        // HUD is hidden (`needs_egui == false`) so the Launcher stays in sync in real time.
        if let Some(sess) = &active_session {
            let live_perms = *sess.session_permissions.read().unwrap();
            if last_emitted_perms != Some(live_perms) {
                last_emitted_perms = Some(live_perms);
                if ipc_bridge.is_some() {
                    IpcBridge::emit(&IpcEvent::SessionPermissionsUpdated {
                        allow_keyboard_mouse: live_perms.allow_keyboard_mouse,
                        allow_gamepad: live_perms.allow_gamepad,
                        allow_clipboard: live_perms.allow_clipboard,
                        allow_file_transfer: live_perms.allow_file_transfer,
                        allow_remote_power: live_perms.allow_remote_power,
                        view_only: live_perms.view_only,
                    });
                }
            }
        }
        let should_render = should_render_this_tick(
            has_new_video_frame,
            ui_dirty,
            needs_egui,
            active_session.is_some(),
            last_render_at.map_or(Duration::from_secs(1), |t| t.elapsed()),
        );
        let mut pending_actions = Vec::new();
        let egui_passive_only = active_session.is_some()
            && !show_no_video_overlay
            && matches!(
                osd_mode,
                OsdDisplayMode::MicroPill | OsdDisplayMode::DetailedBar
            )
            && !voice_typing.open
            && !file_browser.open
            && !chat_ui.open
            && active_toast.is_none()
            && pending_handoff.is_none()
            && !whiteboard_ui.active
            && whiteboard_ui.strokes.is_empty()
            && whiteboard_ui.laser_pos.is_none()
            && reconnect_state.is_none()
            && pending_file_offers.is_empty();
        if !needs_egui {
            cached_passive_egui = None;
        }
        if should_render {
            let egui_overlay = if needs_egui {
                let target_size = [frame_pix_w.max(1), frame_pix_h.max(1)];
                let can_reuse_passive = egui_passive_only
                    && egui_events.is_empty()
                    && !ui_dirty
                    && cached_passive_egui
                        .as_ref()
                        .is_some_and(|(_, sz, ppp, ts)| {
                            *sz == target_size
                                && (*ppp - frame_ppp).abs() < 0.001
                                && ts.elapsed() < Duration::from_millis(125)
                        });
                if can_reuse_passive {
                    let (primitives, sz, ppp, _) = cached_passive_egui.as_ref().unwrap();
                    Some(EguiOverlayFrame {
                        clipped_primitives: primitives.clone(),
                        textures_delta: egui::TexturesDelta::default(),
                        screen_descriptor: ScreenDescriptor {
                            size_in_pixels: *sz,
                            pixels_per_point: *ppp,
                        },
                    })
                } else {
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
                    let mic_rms_dbfs = audio_rt.mic_rms_dbfs();
                    let mic_transmitting = match voice_mode {
                        VoiceInputMode::Muted => false,
                        VoiceInputMode::PushToTalk => ptt_held,
                        VoiceInputMode::Vad => {
                            mic_rms_dbfs > client_settings.audio.vad_threshold_db as f32
                        }
                        VoiceInputMode::OpenMic => true,
                    };

                    // Snapshot telemetry under a sub-5µs lock BEFORE entering `egui_ctx.run` so the
                    // UI layout/tessellation pass NEVER blocks UDP RX, audio, TCP control, or DecodeWorker!
                    let mut tel_snapshot = active_session.as_ref().map(|sess| {
                        let mut guard = sess.telemetry.write().unwrap();
                        let _ = guard.throttled_readout(now);
                        guard.clone()
                    });
                    let full_output = egui_ctx.run(raw_input, |ctx| {
                    if let (Some(sess), Some(tel)) = (&active_session, tel_snapshot.as_mut()) {
                        let dec_name = active_decoder
                            .as_ref()
                            .map(DecodeWorker::backend_name)
                            .unwrap_or_else(|| "none".to_owned());
                        let active_video = sess.active_video_config.read().unwrap().clone();
                        let active_audio_layout = *sess.active_audio_layout.read().unwrap();
                        let negotiated_codecs = sess
                            .negotiated
                            .effective_capabilities
                            .as_ref()
                            .map(|c| c.video_codecs.as_slice())
                            .unwrap_or(&[]);
                        let open_secondary_pairs: Vec<(u8, u32)> = secondary_windows
                            .iter()
                            .map(|sw| (sw.stream_id, sw.display_id))
                            .collect();
                        let live_perms = *sess.session_permissions.read().unwrap();
                        let control_state_snap = sess.control_state();
                        let priv_snap = sess.privacy_status.read().unwrap().clone();
                        privacy_black_screen = priv_snap.black_screen;
                        let hk = &client_settings.hotkeys;
                        let hotkey_hint = if hud_locale.is_zh() {
                            if ipc_bridge.is_some() {
                                format!(
                                    "快捷键：{} 控制面板 · {} 隐/显悬浮球 · {} 办公/游戏鼠标 · {} 切回控制台 · {} 断开",
                                    hk.toggle_hud.display_label(),
                                    hk.toggle_hud_visibility.display_label(),
                                    hk.toggle_mouse_lock.display_label(),
                                    hk.show_launcher.display_label(),
                                    hk.disconnect.display_label(),
                                )
                            } else {
                                format!(
                                    "快捷键：{} 控制面板 · {} 隐/显悬浮球 · {} 办公/游戏鼠标 · {} 断开",
                                    hk.toggle_hud.display_label(),
                                    hk.toggle_hud_visibility.display_label(),
                                    hk.toggle_mouse_lock.display_label(),
                                    hk.disconnect.display_label(),
                                )
                            }
                        } else if ipc_bridge.is_some() {
                            format!(
                                "Hotkeys: {} Panel · {} Hide/Show HUD · {} Office/Game Mouse · {} Console · {} Disconnect",
                                hk.toggle_hud.display_label(),
                                hk.toggle_hud_visibility.display_label(),
                                hk.toggle_mouse_lock.display_label(),
                                hk.show_launcher.display_label(),
                                hk.disconnect.display_label(),
                            )
                        } else {
                            format!(
                                "Hotkeys: {} Panel · {} Hide/Show HUD · {} Office/Game Mouse · {} Disconnect",
                                hk.toggle_hud.display_label(),
                                hk.toggle_hud_visibility.display_label(),
                                hk.toggle_mouse_lock.display_label(),
                                hk.disconnect.display_label(),
                            )
                        };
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
                            file_browser_open: file_browser.open,
                            files_allowed,
                            active_virtual_display_id,
                            mouse_captured: if osd_mode == OsdDisplayMode::ExpandedControlCenter {
                                sdl_mouse.desired_relative
                            } else {
                                mouse_captured
                            },
                            mouse_mode: client_settings.input.mouse_mode,
                            view_only,
                            host_session_permissions: live_perms,
                            control_state: &control_state_snap,
                            can_show_launcher: ipc_bridge.is_some(),
                            camera_active: camera_pumper.is_active(),
                            camera_frames_sent: camera_pumper.frames_sent(),
                            active_file_transfers: &active_file_transfers,
                            pending_file_offers: &pending_file_offers,
                            pending_power_confirm: &mut pending_power_confirm,
                            power_status: power_status.as_deref(),
                            decoder_backend: &dec_name,
                            render_path_label,
                            negotiated_codecs,
                            host_displays: &sess.negotiated.displays,
                            open_secondary_displays: &open_secondary_pairs,
                            local_displays: &local_displays_hud,
                            active_local_display_idx,
                            supports_constant_fps: sess.supports_constant_fps(),
                            scroll_sensitivity_percent: client_settings
                                .input
                                .scroll_sensitivity_percent,
                            macos_accessibility_needed,
                            privacy_black_screen,
                            privacy_supported: priv_snap.supported,
                            privacy_status_detail: &priv_snap.detail,
                            host_health_checks: &sess.negotiated.health_checks,
                            gamepads: &gamepads_snapshot,
                            show_health_drawer: &mut show_health_drawer,
                            hud_theme,
                            hud_locale,
                            hud_position,
                            hud_opacity_percent,
                            compact_hud_mode,
                            drawer_tab: &mut hud_drawer_tab,
                            is_recording: active_decoder
                                .as_ref()
                                .is_some_and(DecodeWorker::is_recording),
                            recording_elapsed_secs: if active_decoder
                                .as_ref()
                                .is_some_and(DecodeWorker::is_recording)
                            {
                                recording_started_at
                                    .map(|t| t.elapsed().as_secs())
                                    .unwrap_or(0)
                            } else {
                                0
                            },
                            screenshot_busy: screenshot_requested_at.is_some(),
                            capture_status: capture_status.as_deref(),
                            chat_open: chat_ui.open,
                            chat_unread: chat_ui.unread_count,
                            whiteboard_active: whiteboard_ui.active,
                            host_platform: sess.host_platform,
                            video_rotation_quarter_turns,
                            android_touch_swipe_mode,
                            hotkey_hint: &hotkey_hint,
                        };
                        if osd_mode != OsdDisplayMode::Hidden || !pending_file_offers.is_empty() {
                            pending_actions.extend(ui::draw_in_stream_osd(
                                ctx, osd_mode, tel, ui_ctx, now,
                            ));
                        }
                        if voice_typing.open {
                            pending_actions.extend(ui::draw_voice_typing_window(
                                ctx,
                                &mut voice_typing,
                                hud_theme,
                                hud_locale,
                                whiteboard_ui.active,
                            ));
                        }
                        if file_browser.open {
                            pending_actions.extend(ui::draw_file_browser_window(
                                ctx,
                                &mut file_browser,
                                &active_file_transfers,
                                hud_theme,
                                hud_locale,
                            ));
                        }
                        if chat_ui.open {
                            pending_actions.extend(ui::draw_chat_window(
                                ctx,
                                &mut chat_ui,
                                hud_theme,
                                hud_locale,
                            ));
                        }
                        if let Some(ph) = &pending_handoff {
                            pending_actions.extend(ui::draw_handoff_approval_card(
                                ctx,
                                ph,
                                now,
                                hud_theme,
                                hud_locale,
                                client_settings.hotkeys.profile
                                    == prismlink_client_core::HotkeyProfile::KdeSafe,
                            ));
                        }
                        if let Some(toast) = &mut active_toast {
                            let (t_actions, dismissed, hovered) = ui::draw_notification_toast(
                                ctx,
                                &toast.title,
                                &toast.body,
                                toast.open_chat_on_click,
                                client_settings.notifications.normalized_toast_position(),
                                client_settings.ui.hud_position.as_str(),
                                pending_handoff.is_some(),
                                hud_theme,
                                hud_locale,
                            );
                            toast.hovered = hovered;
                            pending_actions.extend(t_actions);
                            if dismissed {
                                active_toast = None;
                            }
                        }
                        if show_no_video_overlay {
                            pending_actions.extend(ui::draw_no_video_diagnostic_overlay(
                                ctx,
                                &sess.host_name,
                                sess.negotiated.host_udp_port as u16,
                                tel.link_kind,
                                sess.udp_rx_packets(),
                                sess.elapsed_since_start().as_secs(),
                                client_settings
                                    .session
                                    .relay_server
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty()),
                                auto_relay_attempted_for_session,
                                hud_theme,
                                hud_locale,
                            ));
                        }
                        pending_actions.extend(ui::draw_whiteboard_overlay(
                            ctx,
                            &mut whiteboard_ui,
                            active_video.display_id,
                            hud_theme,
                            hud_locale,
                        ));
                    } else if let Some(rc) = &reconnect_state {
                        let phase = match &rc.inflight {
                            Some(job) if job.awaiting_approval => ui::ReconnectPhase::AwaitingApproval,
                            Some(_) => ui::ReconnectPhase::Connecting,
                            None => ui::ReconnectPhase::Countdown(rc.last_tick_secs.max(1)),
                        };
                        let ui_state = ReconnectUiState {
                            host_name: rc.host_name.clone(),
                            attempt: rc.attempt,
                            max_attempts: rc.max_attempts,
                            phase,
                            last_error: rc.last_error.clone().filter(|_| rc.inflight.is_none()),
                        };
                        pending_actions =
                            ui::draw_reconnect_banner(ctx, &ui_state, hud_theme, hud_locale);
                    } else {
                        dashboard.theme = hud_theme;
                        dashboard.locale = hud_locale;
                        pending_actions = ui::draw_dashboard(ctx, &mut dashboard);
                    }
                });

                    let effective_ppp = full_output.pixels_per_point;
                    let clipped_primitives = egui_ctx.tessellate(full_output.shapes, effective_ppp);
                    let screen_descriptor = ScreenDescriptor {
                        size_in_pixels: [frame_pix_w.max(1), frame_pix_h.max(1)],
                        pixels_per_point: effective_ppp,
                    };
                    if egui_passive_only && full_output.textures_delta.is_empty() {
                        cached_passive_egui = Some((
                            clipped_primitives.clone(),
                            screen_descriptor.size_in_pixels,
                            screen_descriptor.pixels_per_point,
                            Instant::now(),
                        ));
                    } else {
                        cached_passive_egui = None;
                    }
                    Some(EguiOverlayFrame {
                        clipped_primitives,
                        textures_delta: full_output.textures_delta,
                        screen_descriptor,
                    })
                }
            } else {
                None
            };

            let t_present = Instant::now();
            renderer.render_frame(egui_overlay);
            last_render_at = Some(Instant::now());
            ui_dirty = !pending_actions.is_empty();
            if let Some(sess) = &active_session {
                let present_ms = t_present.elapsed().as_secs_f32() * 1000.0;
                let mut tel = sess.telemetry.write().unwrap();
                // Smooth render time EMA (upload + present)
                tel.waterfall.render_ms = (tel.waterfall.render_ms * 0.7) + (present_ms * 0.3);
            }
        }

        // Process UI actions cleanly outside egui borrow
        for act in pending_actions {
            match act {
                UiAction::RefreshDiscovery => {
                    if inflight_discovery.is_none() {
                        let kh_snap = known_hosts.clone();
                        let relay_srv = client_settings.session.relay_server.clone();
                        let relay_key = client_settings.session.relay_key.clone();
                        dashboard.status_banner = Some("Refreshing hosts...".to_owned());
                        inflight_discovery = Some(rt.spawn(async move {
                            discover_unified_hosts_with_relay(
                                &kh_snap,
                                Duration::from_millis(850),
                                true,
                                relay_srv.as_deref(),
                                relay_key.as_deref(),
                            )
                            .await
                        }));
                    }
                }
                UiAction::WakeOnLan { display_name, mac } => {
                    if let Some((_, _, h)) = inflight_wol.take() {
                        h.abort();
                    }
                    dashboard.status_banner =
                        Some(format!("Sending Wake-on-LAN to {display_name}..."));
                    inflight_wol = Some((
                        display_name,
                        mac,
                        rt.spawn(async move { wake_host_wol(mac).await }),
                    ));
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
                        let local_specs: Vec<LocalDisplaySpec> =
                            local_sdl_displays.iter().map(|d| d.spec.clone()).collect();
                        let (res_w, res_h, target_fps, constant_fps) =
                            resolve_video_targets_for_display(
                                &client_settings,
                                &local_specs,
                                active_local_display_idx,
                                cli.width,
                                cli.height,
                                cli.fps,
                            );
                        let mut opts = ConnectOptions::direct_lan(tcp_addr, udp_port, preset);
                        opts.device_policy_path = Some(
                            prismlink_client_core::connector::default_host_data_dir()
                                .join("paired_devices.toml"),
                        );
                        opts.require_pinned_host_for_password = true;
                        opts.preferred_codec = codec;
                        opts.preferred_audio_layout = audio_layout;
                        opts.prefer_hdr10 = prefer_hdr10;
                        opts.prefer_yuv444 = prefer_yuv444;
                        opts.target_width = res_w;
                        opts.target_height = res_h;
                        opts.target_fps = target_fps;
                        opts.constant_fps = constant_fps;
                        opts.file_transfer_enabled =
                            client_settings.file_transfer.enabled && !view_only;
                        opts.file_receive_mode = client_settings.file_transfer.receive_mode;
                        opts.app_id = cli.app_id.clone();
                        opts.quit_app_on_disconnect =
                            client_settings.session.quit_app_on_disconnect;
                        opts.unattended_password = resolved_cli_password.clone();
                        if let Some(old) = inflight_connect.take() {
                            old.handle.abort();
                        }
                        dashboard.status_banner = Some(format!("Connecting to {tcp_addr}..."));
                        inflight_connect = Some(spawn_async_connect(
                            &rt,
                            &client_identity,
                            opts,
                            ConnectOrigin::Direct,
                        ));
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
                    let local_specs: Vec<LocalDisplaySpec> =
                        local_sdl_displays.iter().map(|d| d.spec.clone()).collect();
                    let (res_w, res_h, target_fps, constant_fps) =
                        resolve_video_targets_for_display(
                            &client_settings,
                            &local_specs,
                            active_local_display_idx,
                            cli.width,
                            cli.height,
                            cli.fps,
                        );
                    let opts = ConnectOptions {
                        device_policy_path: Some(
                            prismlink_client_core::connector::default_host_data_dir()
                                .join("paired_devices.toml"),
                        ),
                        client_name: "PrismLink-Desktop".into(),
                        candidates: card.endpoints.clone(),
                        preferred_ip: card.preferred_ip,
                        expected_host_id: if card.host_id_synthetic {
                            None
                        } else {
                            Some(card.host_id)
                        },
                        require_pinned_host_for_password: true,
                        pairing_pin: None,
                        unattended_password: resolved_cli_password.clone(),
                        preset,
                        preferred_codec: codec,
                        prefer_auto_codec: client_settings.video.codec == CodecPreference::Auto,
                        preferred_audio_layout: audio_layout,
                        prefer_hdr10,
                        prefer_yuv444,
                        target_width: res_w,
                        target_height: res_h,
                        target_fps,
                        constant_fps,
                        bitrate_kbps: Some(client_settings.video.bitrate_kbps),
                        mute_host_speakers: client_settings.audio.mute_host_speakers,
                        request_auto_unlock: client_settings.session.auto_unlock_on_connect,
                        abr_enabled: client_settings.video.abr_enabled,
                        enable_camera_uplink: client_settings.camera.enabled,
                        app_id: cli.app_id.clone(),
                        quit_app_on_disconnect: client_settings.session.quit_app_on_disconnect,
                        clipboard_enabled: client_settings.clipboard.enabled,
                        clipboard_direction: client_settings.clipboard.direction,
                        clipboard_max_mb: client_settings.clipboard.max_item_mb,
                        file_transfer_enabled: client_settings.file_transfer.enabled && !view_only,
                        file_receive_mode: client_settings.file_transfer.receive_mode,
                        file_save_dir: PathBuf::from(
                            &client_settings.file_transfer.default_save_dir,
                        ),
                        file_max_mb: client_settings.file_transfer.max_file_mb,
                        file_rate_limit_mbps: client_settings.file_transfer.rate_limit_mbps,
                        relay_server: client_settings.session.relay_server.clone(),
                        relay_key: client_settings.session.relay_key.clone(),
                        resume_session_id: 0,
                        resume_token: Vec::new(),
                    };
                    if let Some(old) = inflight_connect.take() {
                        old.handle.abort();
                    }
                    dashboard.status_banner =
                        Some(format!("Connecting to {}...", card.display_name));
                    inflight_connect = Some(spawn_async_connect(
                        &rt,
                        &client_identity,
                        opts,
                        ConnectOrigin::Card {
                            wol_mac: card.wol_mac,
                            platform_os: card.platform_os,
                            endpoints: card.endpoints,
                        },
                    ));
                }
                UiAction::SubmitPin(pin) => {
                    if let Some(mut opts) = pending_connect_opts.clone() {
                        opts.pairing_pin = Some(pin);
                        opts.unattended_password = None;
                        if let Some(old) = inflight_connect.take() {
                            old.handle.abort();
                        }
                        if let Some(modal) = &mut dashboard.pin_prompt {
                            modal.error_msg = None;
                        }
                        dashboard.status_banner = Some("Verifying PIN...".to_owned());
                        inflight_connect = Some(spawn_async_connect(
                            &rt,
                            &client_identity,
                            opts,
                            ConnectOrigin::PinOrPassword,
                        ));
                    }
                }
                UiAction::SubmitUnattendedPassword(password) => {
                    if let Some(mut opts) = pending_connect_opts.clone() {
                        opts.pairing_pin = None;
                        opts.unattended_password = Some(password);
                        if let Some(old) = inflight_connect.take() {
                            old.handle.abort();
                        }
                        if let Some(modal) = &mut dashboard.pin_prompt {
                            modal.error_msg = None;
                        }
                        dashboard.status_banner = Some("Verifying access password...".to_owned());
                        inflight_connect = Some(spawn_async_connect(
                            &rt,
                            &client_identity,
                            opts,
                            ConnectOrigin::PinOrPassword,
                        ));
                    }
                }
                UiAction::CancelPin => {
                    if let Some(job) = inflight_connect.take() {
                        job.handle.abort();
                    }
                    dashboard.pin_prompt = None;
                    dashboard.status_banner = None;
                    pending_connect_opts = None;
                }
                UiAction::SwitchPreset(p) => {
                    active_preset = p;
                    if client_settings.input.mouse_mode != MouseMode::SmartHybrid {
                        match p {
                            ScenePreset::Studio444 | ScenePreset::MobileEco => {
                                client_settings.input.mouse_mode = MouseMode::AbsoluteDesktop;
                                sdl_mouse.set_desired(false);
                            }
                            _ => {
                                client_settings.input.mouse_mode = MouseMode::RelativeGame;
                                if !view_only && !host_forces_view_only {
                                    sdl_mouse.set_desired(true);
                                }
                            }
                        }
                    }
                    if let Some(sess) = &active_session {
                        sess.reconfigure_preset(p);
                    }
                }
                UiAction::SwitchCodec(new_codec) => {
                    if let Some(sess) = &active_session {
                        let prev_video = sess.active_video_config.read().unwrap().clone();
                        let mut video = prev_video.clone();
                        video.codec = new_codec;
                        sess.reconfigure_stream(active_preset, video, None);
                        // Stop old decode thread cleanly before spawning replacement on same video_rx
                        active_decoder = None;
                        match DecodeWorker::spawn(
                            sess,
                            new_codec,
                            client_settings.video.decoder_mode,
                            renderer.wants_drm_prime(),
                        ) {
                            Ok(dec) => {
                                info!(
                                    codec = ?new_codec,
                                    decoder = %dec.backend_name(),
                                    "Live codec hot-switched"
                                );
                                active_decoder = Some(dec);
                                current_decoder_codec = Some(new_codec);
                                sess.request_idr("codec-hot-switch");
                            }
                            Err(e) => {
                                warn!(error = %e, codec = ?new_codec, "Failed to switch VideoDecoder; rolling back to previous codec");
                                sess.reconfigure_stream(active_preset, prev_video.clone(), None);
                                if let Ok(restored) = DecodeWorker::spawn(
                                    sess,
                                    prev_video.codec,
                                    client_settings.video.decoder_mode,
                                    renderer.wants_drm_prime(),
                                ) {
                                    active_decoder = Some(restored);
                                    sess.request_idr("codec-rollback");
                                }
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
                UiAction::ToggleConstantFps(enable) => {
                    client_settings.video.frame_rate_mode = if enable {
                        FrameRateMode::FixedCfr
                    } else {
                        FrameRateMode::DynamicVfr
                    };
                    if let Some(sess) = &active_session {
                        let mut video = sess.active_video_config.read().unwrap().clone();
                        video.constant_fps = enable && sess.supports_constant_fps();
                        sess.reconfigure_stream(active_preset, video, None);
                    }
                }
                UiAction::SetScrollSensitivityPercent(pct) => {
                    client_settings.input.scroll_sensitivity_percent = pct.clamp(50, 300);
                }
                UiAction::SwitchAudioLayout(layout) => {
                    if let Some(sess) = &active_session {
                        sess.reconfigure_audio_layout(layout);
                    }
                    audio_rt.ensure_channels(layout.channels());
                }
                UiAction::SetAudioMuted(muted) => {
                    audio_muted = muted;
                }
                UiAction::SetAudioVolume(vol) => {
                    audio_volume = vol.clamp(0.0, 2.0);
                }
                UiAction::SetHostSpeakersMuted(muted) => {
                    host_speakers_muted = muted;
                    if let Some(sess) = &active_session {
                        sess.set_host_audio_mute(muted);
                    }
                }
                UiAction::ToggleViewOnly(vo) => {
                    view_only = vo;
                    let enabled = !vo && client_settings.file_transfer.enabled;
                    if let Some(sess) = &active_session {
                        sess.set_file_transfer_enabled(enabled);
                    }
                    if let Some(opts) = &mut last_connected_opts {
                        opts.file_transfer_enabled = enabled;
                    }
                    if view_only {
                        sdl_mouse.set_desired(false);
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
                UiAction::RotateVideoCw => {
                    video_rotation_quarter_turns = (video_rotation_quarter_turns + 1) & 3;
                    renderer.set_rotation_quarter_turns(video_rotation_quarter_turns);
                    ui_dirty = true;
                }
                UiAction::FitWindowToVideoAspect => {
                    if !is_fullscreen {
                        let (vw, vh) = renderer.video_dimensions();
                        if vw > 0 && vh > 0 {
                            let (max_w, max_h) = window
                                .get_display()
                                .ok()
                                .and_then(|d| d.get_usable_bounds().ok())
                                .map(|r| {
                                    (
                                        ((r.width() as f32) * 0.86) as u32,
                                        ((r.height() as f32) * 0.86) as u32,
                                    )
                                })
                                .unwrap_or((1440, 900));
                            let aspect = vw as f32 / vh as f32;
                            let (tw, th) = if aspect < 1.0 {
                                let h = max_h.clamp(560, 1280);
                                let w =
                                    ((h as f32 * aspect).round() as u32).clamp(360, max_w.max(360));
                                (w, h)
                            } else {
                                let w = (vw.min(max_w)).clamp(640, max_w.max(640));
                                let h =
                                    ((w as f32 / aspect).round() as u32).clamp(360, max_h.max(360));
                                (w, h)
                            };
                            let _ = window.set_size(tw, th);
                            let (pw, ph) = window.size_in_pixels();
                            renderer.resize(pw, ph);
                            ui_dirty = true;
                        }
                    }
                }
                UiAction::ToggleAndroidTouchSwipe(enabled) => {
                    android_touch_swipe_mode = enabled;
                    ui_dirty = true;
                }
                UiAction::SendRemotePower { action, dry_run } => {
                    if let Some(sess) = &active_session {
                        if !dry_run
                            && matches!(
                                action,
                                RemotePowerAction::Shutdown
                                    | RemotePowerAction::Restart
                                    | RemotePowerAction::Sleep
                            )
                        {
                            expect_non_retryable_disconnect = true;
                        }
                        sess.send_remote_power(action, dry_run);
                    }
                }
                UiAction::SendFilePath(path_str) => {
                    if let Some(sess) = &active_session {
                        sess.send_file(
                            PathBuf::from(&path_str),
                            client_settings.file_transfer.rate_limit_mbps,
                        );
                        file_browser.manual_upload_path.clear();
                    }
                }
                UiAction::CancelFileTransfer(tid) => {
                    if let Some(sess) = &active_session {
                        sess.cancel_file_transfer(tid);
                    }
                }
                UiAction::RespondIncomingFileOffer {
                    transfer_id,
                    accept,
                } => {
                    pending_file_offers.retain(|o| o.transfer_id != transfer_id);
                    if let Some(sess) = &active_session {
                        sess.respond_incoming_file_offer(transfer_id, accept);
                    }
                    ui_dirty = true;
                }
                UiAction::ToggleFileBrowserWindow => {
                    file_browser.open = !file_browser.open && files_allowed;
                    if file_browser.open {
                        file_browser.local_entries = scan_local_dir(&file_browser.local_dir);
                        if let Some(sess) = &active_session {
                            file_browser.loading_remote = true;
                            sess.list_remote_dir(file_browser.remote_path.clone());
                        }
                    }
                    ui_dirty = true;
                }
                UiAction::BrowseLocalDir(dir) => {
                    if dir.is_dir() {
                        file_browser.local_dir = dir;
                        file_browser.local_entries = scan_local_dir(&file_browser.local_dir);
                        ui_dirty = true;
                    }
                }
                UiAction::BrowseRemoteDir(path) => {
                    if let Some(sess) = &active_session {
                        file_browser.remote_path = path.clone();
                        file_browser.loading_remote = true;
                        sess.list_remote_dir(path);
                        ui_dirty = true;
                    }
                }
                UiAction::RemoteMkdir(path) => {
                    if let Some(sess) = &active_session {
                        sess.remote_mkdir(path);
                        ui_dirty = true;
                    }
                }
                UiAction::RemoteDelete(path) => {
                    if let Some(sess) = &active_session {
                        sess.remote_delete(path);
                        ui_dirty = true;
                    }
                }
                UiAction::DownloadRemotePath(path) => {
                    if let Some(sess) = &active_session {
                        // Save directly into the user's currently open local pane directory!
                        sess.set_file_save_dir(file_browser.local_dir.clone());
                        sess.download_remote_path(path.clone());
                        file_browser.status = Some(if hud_locale.is_zh() {
                            format!("已请求下载 · {path}")
                        } else {
                            format!("Requested download: {path}")
                        });
                        ui_dirty = true;
                    }
                }
                UiAction::UploadLocalToRemote {
                    local_path,
                    is_dir,
                    remote_dir,
                } => {
                    if let Some(sess) = &active_session {
                        let rate = client_settings.file_transfer.rate_limit_mbps;
                        let target_spec = format!("@browse:{remote_dir}");
                        if is_dir {
                            match sess.send_folder_recursive(local_path.clone(), target_spec, rate)
                            {
                                Ok(ids) => {
                                    file_browser.status =
                                        Some(ui::queued_folder(ids.len(), hud_locale.is_zh()));
                                }
                                Err(e) => {
                                    file_browser.status = Some(
                                        ui::transfer_reason(&e.to_string(), hud_locale.is_zh())
                                            .to_owned(),
                                    );
                                }
                            }
                        } else {
                            sess.send_file_to_dir(local_path.clone(), target_spec, rate);
                            let name = local_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("file");
                            file_browser.status = Some(if hud_locale.is_zh() {
                                format!("已加入上传队列 · {name}")
                            } else {
                                format!("Upload queued · {name}")
                            });
                        }
                        ui_dirty = true;
                    }
                }
                UiAction::SetVoiceMode(mode) => {
                    voice_mode = mode;
                    if mode == VoiceInputMode::Muted && !voice_typing.recording {
                        audio_rt.force_stop_mic();
                    }
                }
                UiAction::SetAecEnabled(enabled) => {
                    client_settings.audio.aec3_enabled = enabled;
                    if let Some(sess) = &active_session {
                        sess.apply_audio_dsp_config(settings_to_dsp_config(&client_settings));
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
                        if let Some(utt_16k) = voice_segmenter.lock().unwrap().flush()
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
                        let _ = voice_segmenter.lock().unwrap().flush();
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
                    }
                }
                UiAction::DestroyVirtualDisplay => {
                    if let Some(sess) = &active_session {
                        let real_id = sess
                            .active_virtual_display_id
                            .read()
                            .unwrap()
                            .or(active_virtual_display_id);
                        if let Some(id) = real_id {
                            sess.destroy_virtual_display(id);
                            active_virtual_display_id = None;
                        }
                    }
                }
                UiAction::SwitchDisplay(display_id) => {
                    if let Some(sess) = &active_session {
                        sess.switch_display(display_id);
                        sess.active_video_config.write().unwrap().display_id = display_id;
                    }
                }
                UiAction::MoveToLocalDisplay(target_idx) => {
                    local_sdl_displays = enumerate_local_sdl_displays(&video);
                    local_displays_hud = local_displays_to_hud_items(&local_sdl_displays);
                    if target_idx < local_sdl_displays.len() {
                        active_local_display_idx = target_idx;
                        let target_mode = if is_fullscreen {
                            fullscreen_pref_mode
                        } else {
                            DisplayWindowMode::Windowed
                        };
                        apply_window_display_and_mode(
                            &mut window,
                            &local_sdl_displays,
                            active_local_display_idx,
                            target_mode,
                        );
                        let (pw, ph) = window.size_in_pixels();
                        if pw >= 64 && ph >= 64 {
                            renderer.resize(pw, ph);
                            if active_session.is_some()
                                && client_settings.video.resolution_mode
                                    == ResolutionMode::MatchClient
                            {
                                match_client_resize_pending =
                                    Some((Instant::now() + Duration::from_millis(250), pw, ph));
                            }
                        }
                        if client_settings.video.fps_mode == FpsMode::MatchDisplay
                            && let Some(sess) = &active_session
                        {
                            let hz = local_sdl_displays[active_local_display_idx]
                                .spec
                                .refresh_rate_hz
                                .clamp(15, 360);
                            let mut vcfg = sess.active_video_config.read().unwrap().clone();
                            if vcfg.fps != hz {
                                vcfg.fps = hz;
                                sess.reconfigure_stream(active_preset, vcfg, None);
                            }
                        }
                        ui_dirty = true;
                    }
                }
                UiAction::RequestMacosAccessibility => {
                    let granted = macos_key_grab::request_macos_accessibility_permission();
                    macos_key_grab.refresh_now();
                    if granted {
                        macos_key_grab.set_active(want_kb_grab);
                    }
                    ui_dirty = true;
                }
                UiAction::ResetMacosAccessibility => {
                    let granted =
                        macos_key_grab::reset_and_request_macos_accessibility_permission();
                    macos_key_grab.refresh_now();
                    if granted {
                        macos_key_grab.set_active(want_kb_grab);
                    }
                    ui_dirty = true;
                }
                UiAction::OpenSecondaryDisplayWindow(display_id) => {
                    if let Some(sess) = &active_session
                        && !secondary_windows
                            .iter()
                            .any(|sw| sw.display_id == display_id)
                    {
                        let mut vcfg = sess.active_video_config.read().unwrap().clone();
                        vcfg.display_id = display_id;
                        if let Some(dinfo) = sess
                            .negotiated
                            .displays
                            .iter()
                            .find(|d| d.display_id == display_id)
                        {
                            vcfg.width = dinfo.width.clamp(360, 3840) & !1;
                            vcfg.height = dinfo.height.clamp(360, 3840) & !1;
                        }
                        match sess.open_display_stream(display_id, vcfg.clone()) {
                            Ok((stream_id, sec_rx)) => {
                                let title = format!(
                                    "PrismLink — {} (Display #{})",
                                    sess.host_name,
                                    display_id + 1
                                );
                                match video
                                    .window(&title, 1280, 720)
                                    .resizable()
                                    .high_pixel_density()
                                    .build()
                                {
                                    Ok(mut sec_win) => {
                                        set_sdl_window_icon(&mut sec_win);
                                        let (sw, sh) = sec_win.size_in_pixels();
                                        match create_wgpu_renderer_for_window(
                                            &sec_win,
                                            client_settings.video.render_backend,
                                            sw,
                                            sh,
                                        ) {
                                            Ok(mut sec_renderer) => {
                                                sec_renderer.set_present_config(
                                                    client_settings.video.vsync,
                                                    client_settings.video.frame_pacing,
                                                );
                                                sec_renderer.set_scale_mode(
                                                    client_settings.video.scale_mode,
                                                );
                                                match DecodeWorker::spawn_from_rx(
                                                    sec_rx,
                                                    None,
                                                    sess.clone_pli_handle_for_stream(stream_id),
                                                    vcfg.codec,
                                                    client_settings.video.decoder_mode,
                                                    sec_renderer.wants_drm_prime(),
                                                ) {
                                                    Ok(sec_dec) => {
                                                        info!(
                                                            stream_id,
                                                            display_id,
                                                            "Opened concurrent secondary display window"
                                                        );
                                                        secondary_windows.push(
                                                            SecondaryDisplayWindow {
                                                                stream_id,
                                                                display_id,
                                                                decoder: sec_dec,
                                                                renderer: sec_renderer,
                                                                window: sec_win,
                                                            },
                                                        );
                                                    }
                                                    Err(e) => {
                                                        warn!(error = %e, "secondary window decoder init failed");
                                                        drop(sec_renderer);
                                                        sess.close_display_stream(stream_id);
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                warn!(error = %e, "secondary window renderer init failed");
                                                sess.close_display_stream(stream_id);
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "secondary SDL3 window creation failed");
                                        sess.close_display_stream(stream_id);
                                    }
                                }
                            }
                            Err(e) => {
                                warn!(display_id, error = %e, "open_display_stream rejected");
                            }
                        }
                    }
                }
                UiAction::CloseSecondaryDisplayWindow(stream_id) => {
                    if let Some(pos) = secondary_windows
                        .iter()
                        .position(|sw| sw.stream_id == stream_id)
                    {
                        let _closed = secondary_windows.remove(pos);
                        if let Some(sess) = &active_session {
                            sess.close_display_stream(stream_id);
                        }
                    }
                }
                UiAction::TogglePrivacyMode(enable) => {
                    privacy_black_screen = enable;
                    if let Some(sess) = &active_session {
                        sess.set_privacy_mode(enable, enable);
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
                    if active_session.is_some() && !view_only && !host_forces_view_only {
                        let next_locked = !sdl_mouse.desired_relative;
                        sdl_mouse.set_desired(next_locked);
                        if client_settings.input.mouse_mode == MouseMode::SmartHybrid {
                            smart_hybrid.on_manual_toggle(next_locked);
                        }
                        ui_dirty = true;
                    }
                }
                UiAction::RequestControlHandoff => {
                    if let Some(sess) = &active_session {
                        sess.request_control_handoff("");
                        let zh = hud_locale.is_zh();
                        active_toast = Some(ClientHudToast::new(
                            if zh {
                                "已发送控制权请求".to_owned()
                            } else {
                                "Control Request Sent".to_owned()
                            },
                            if zh {
                                "正在等待当前控制端同意，若控权空闲将立即接管".to_owned()
                            } else {
                                "Waiting for active controller approval (or taking vacant seat)"
                                    .to_owned()
                            },
                            false,
                            &client_settings.notifications,
                        ));
                        ui_dirty = true;
                    }
                }
                UiAction::RespondControlHandoff {
                    request_id,
                    approve,
                } => {
                    if let Some(sess) = &active_session {
                        sess.respond_control_handoff(request_id, approve, "");
                    }
                    pending_handoff = None;
                    ui_dirty = true;
                }
                UiAction::ReleaseControl => {
                    if let Some(sess) = &active_session {
                        sess.release_control("");
                    }
                    ui_dirty = true;
                }
                UiAction::ShowLauncher => {
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    sdl_mouse.force_release(
                        &sdl,
                        &mut window,
                        Some(&mut egui_events),
                        Some(&mut cursor_pos),
                    );
                    if client_settings.input.mouse_mode == MouseMode::SmartHybrid {
                        smart_hybrid.on_manual_toggle(false);
                    }
                    macos_key_grab.set_active(false);
                    if is_fullscreen {
                        is_fullscreen = false;
                        apply_window_display_and_mode(
                            &mut window,
                            &local_sdl_displays,
                            active_local_display_idx,
                            DisplayWindowMode::Windowed,
                        );
                    }
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::ShowLauncher);
                    }
                    ui_dirty = true;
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
                        let mode_str = match m {
                            OsdDisplayMode::Hidden => "hidden",
                            OsdDisplayMode::StatusDot => "status_dot",
                            OsdDisplayMode::DetailedBar => "detailed_bar",
                            _ => "micro_pill",
                        }
                        .to_owned();
                        client_settings.ui.hud_default_mode = mode_str.clone();
                        let mut persisted =
                            ClientSettings::load_from_path(&settings_path).unwrap_or_default();
                        persisted.ui.hud_default_mode = mode_str;
                        let _ = persisted.save_atomic(&settings_path);
                    }
                    osd_mode = m;
                }
                UiAction::SetCompactHudMode(m) => {
                    if matches!(
                        m,
                        OsdDisplayMode::StatusDot
                            | OsdDisplayMode::MicroPill
                            | OsdDisplayMode::DetailedBar
                            | OsdDisplayMode::Hidden
                    ) {
                        compact_hud_mode = m;
                        let mode_str = match m {
                            OsdDisplayMode::Hidden => "hidden",
                            OsdDisplayMode::StatusDot => "status_dot",
                            OsdDisplayMode::DetailedBar => "detailed_bar",
                            _ => "micro_pill",
                        }
                        .to_owned();
                        client_settings.ui.hud_default_mode = mode_str.clone();
                        let mut persisted =
                            ClientSettings::load_from_path(&settings_path).unwrap_or_default();
                        persisted.ui.hud_default_mode = mode_str;
                        let _ = persisted.save_atomic(&settings_path);
                    }
                    // Intentionally keep `osd_mode` unchanged (e.g. stay inside ExpandedControlCenter)
                }
                UiAction::SetHudPosition(pos) => {
                    hud_position = pos;
                    let pos_str = pos.as_str().to_owned();
                    client_settings.ui.hud_position = pos_str.clone();
                    let mut persisted =
                        ClientSettings::load_from_path(&settings_path).unwrap_or_default();
                    persisted.ui.hud_position = pos_str;
                    let _ = persisted.save_atomic(&settings_path);
                }
                UiAction::SetHudOpacity(pct) => {
                    hud_opacity_percent = pct.clamp(30, 100);
                    client_settings.ui.hud_opacity_percent = hud_opacity_percent;
                    let mut persisted =
                        ClientSettings::load_from_path(&settings_path).unwrap_or_default();
                    persisted.ui.hud_opacity_percent = hud_opacity_percent;
                    let _ = persisted.save_atomic(&settings_path);
                }
                UiAction::TakeScreenshot => {
                    if screenshot_requested_at.is_none()
                        && let Some(dec) = &active_decoder
                    {
                        dec.request_screenshot(capture_tx.clone());
                        screenshot_requested_at = Some(Instant::now());
                        capture_status = Some(
                            if hud_locale.is_zh() {
                                "正在保存 PNG 截图…"
                            } else {
                                "Saving PNG screenshot…"
                            }
                            .into(),
                        );
                        ui_dirty = true;
                    }
                }
                UiAction::ToggleRecording => {
                    if let (Some(sess), Some(dec)) = (&active_session, &active_decoder) {
                        if dec.is_recording() {
                            sess.set_audio_recorder_tap(None);
                            dec.recorder.stop();
                            recording_started_at = None;
                        } else if !dec.stop.load(Ordering::Acquire) {
                            let vcfg = sess.active_video_config.read().unwrap().clone();
                            let audio_ch = sess.active_audio_layout.read().unwrap().channels();
                            let out = crate::recorder::default_capture_path("recording", "mkv");
                            match LocalStreamRecorder::start(
                                out.clone(),
                                vcfg.codec,
                                vcfg.width,
                                vcfg.height,
                                vcfg.fps,
                                audio_ch,
                            ) {
                                Ok(writer) => {
                                    let (audio_tx, audio_rx) = crossbeam_channel::bounded(256);
                                    if !dec.recorder.start(
                                        writer,
                                        audio_rx,
                                        sess.elapsed_since_start(),
                                        capture_tx.clone(),
                                    ) {
                                        continue;
                                    }
                                    sess.set_audio_recorder_tap(Some(audio_tx));
                                    recording_started_at = Some(Instant::now());
                                    sess.request_idr("recording-start-idr");
                                    capture_status = Some(if hud_locale.is_zh() {
                                        format!(
                                            "正在录制 MKV（Opus {audio_ch} 声道）· {}",
                                            out.display()
                                        )
                                    } else {
                                        format!(
                                            "Recording MKV (Opus {audio_ch} ch) · {}",
                                            out.display()
                                        )
                                    });
                                }
                                Err(e) => {
                                    let _ = capture_tx.send(CaptureEvent::Recording(Err(e)));
                                }
                            }
                        }
                        ui_dirty = true;
                    }
                }
                UiAction::SetChatDrawerOpen(open) => {
                    chat_ui.set_open(open);
                    ui_dirty = true;
                }
                UiAction::SendChatMessage(text) => {
                    if let Some(sess) = &active_session {
                        let sent = sess.send_chat_message(text);
                        if !sent.text.is_empty() {
                            chat_ui.self_message_ids.insert(sent.message_id);
                            chat_ui.messages.push(sent);
                            ui_dirty = true;
                        }
                    }
                }
                UiAction::ToggleWhiteboard => {
                    whiteboard_ui.active = !whiteboard_ui.active;
                    ui_dirty = true;
                }
                UiAction::SendAnnotation(ev) => {
                    if let Some(sess) = &active_session {
                        sess.send_annotation(ev);
                    }
                }
                UiAction::CancelReconnect => {
                    if let Some(mut rc) = reconnect_state.take()
                        && let Some(h) = rc.inflight.take()
                    {
                        h.handle.abort();
                    }
                    ui_dirty = true;
                    if ipc_bridge.is_some() {
                        IpcBridge::emit(&IpcEvent::Disconnected {
                            reason: "reconnect_cancelled".into(),
                        });
                        break 'main_loop;
                    }
                }
                UiAction::ReconnectNow => {
                    if let Some(opts) = last_connected_opts.clone() {
                        let host_name = active_session
                            .as_ref()
                            .map(|s| s.host_name.clone())
                            .unwrap_or_else(|| "Host".to_owned());
                        auto_relay_attempted_for_session = false;
                        disconnect_session(
                            &mut active_session,
                            &mut active_decoder,
                            &mut renderer,
                            &mut audio_rt,
                            &mut clipboard_bridge,
                            &mut voice_typing,
                            &mut active_virtual_display_id,
                            &sdl,
                            &mut window,
                            &mut sdl_mouse,
                        );
                        reconnect_state = Some(ReconnectController {
                            opts,
                            host_name,
                            attempt: 1,
                            max_attempts: 3,
                            base_interval_secs: 2,
                            next_retry_at: Instant::now(),
                            last_error: None,
                            last_tick_secs: 0,
                            inflight: None,
                        });
                        ui_dirty = true;
                    }
                }
                UiAction::Disconnect => {
                    auto_relay_attempted_for_session = false;
                    macos_key_grab.set_active(false);
                    release_all_held_remote_inputs(
                        active_session.as_deref(),
                        &client_settings,
                        &mut sdl_pressed_hids,
                        &mut macos_pressed_hids,
                        &mut pressed_mouse_buttons,
                    );
                    if let Some(job) = inflight_connect.take() {
                        job.handle.abort();
                    }
                    if let Some(mut rc) = reconnect_state.take()
                        && let Some(h) = rc.inflight.take()
                    {
                        h.handle.abort();
                    }
                    secondary_windows.clear();
                    privacy_black_screen = false;
                    file_browser.open = false;
                    chat_ui.open = false;
                    whiteboard_ui.active = false;
                    recording_started_at = None;
                    camera_pumper.stop(active_session.as_deref());
                    pending_handoff = None;
                    prev_control_role = None;
                    smart_hybrid.reset();
                    current_decoder_codec = None;
                    expect_non_retryable_disconnect = false;
                    disconnect_session(
                        &mut active_session,
                        &mut active_decoder,
                        &mut renderer,
                        &mut audio_rt,
                        &mut clipboard_bridge,
                        &mut voice_typing,
                        &mut active_virtual_display_id,
                        &sdl,
                        &mut window,
                        &mut sdl_mouse,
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

        // Record any active-session main-loop stall > 100ms for in-stream diagnostic visibility.
        if let Some(sess) = &active_session {
            let iter_ms = loop_iter_start.elapsed().as_secs_f32() * 1000.0;
            if iter_ms >= 100.0 {
                sess.telemetry
                    .write()
                    .unwrap()
                    .record_main_loop_stall(iter_ms);
                warn!(
                    stall_ms = iter_ms,
                    "Main UI/render loop stall >100ms detected"
                );
            }
        }

        // Event-driven main-loop sleep via SDL3 WaitEventTimeout:
        // - Wakes instantaneously (<50us) on mouse/keyboard/window events or `VideoFrameReadyWake`
        //   posted by `DecodeWorker`, eliminating the old 2,000 Hz `sleep(500us)` spin loop!
        if active_session.is_none() {
            if !ui_dirty {
                pending_first_event = event_pump.wait_event_timeout_ms(16);
            }
        } else if !has_new_video_frame && !ui_dirty {
            let has_active_pad = gamepad_mgr
                .as_ref()
                .is_some_and(|m| !m.connected_infos().is_empty());
            let wait_ms = if has_active_pad { 3 } else { 8 };
            pending_first_event = event_pump.wait_event_timeout_ms(wait_ms);
        }
    }

    if let Some(job) = inflight_connect.take() {
        job.handle.abort();
    }
    if let Some(h) = inflight_discovery.take() {
        h.abort();
    }
    if let Some((_, _, h)) = inflight_wol.take() {
        h.abort();
    }
    secondary_windows.clear();
    let was_reconnecting = if let Some(mut rc) = reconnect_state.take() {
        if let Some(h) = rc.inflight.take() {
            h.handle.abort();
        }
        true
    } else {
        false
    };
    macos_key_grab.set_active(false);
    release_all_held_remote_inputs(
        active_session.as_deref(),
        &client_settings,
        &mut sdl_pressed_hids,
        &mut macos_pressed_hids,
        &mut pressed_mouse_buttons,
    );
    if let Some(sess) = active_session.take() {
        camera_pumper.stop(Some(&sess));
        sess.disconnect();
        if ipc_bridge.is_some() {
            IpcBridge::emit(&IpcEvent::Disconnected {
                reason: "window_closed".into(),
            });
        }
    } else if was_reconnecting && ipc_bridge.is_some() {
        IpcBridge::emit(&IpcEvent::Disconnected {
            reason: "window_closed".into(),
        });
    }
    drop(renderer);
    let _ = &mut window;
    Ok(())
}

fn scan_local_dir(dir: &std::path::Path) -> Vec<LocalDirEntry> {
    let mut entries = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return entries;
    };
    for ent in rd.flatten().take(1000) {
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            continue;
        }
        entries.push(LocalDirEntry {
            name,
            full_path: ent.path(),
            is_dir,
            size_bytes: if is_dir { 0 } else { meta.len() },
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

enum ConnectOrigin {
    Direct,
    Card {
        wol_mac: Option<[u8; 6]>,
        platform_os: String,
        endpoints: Vec<prismlink_net::CandidateEndpoint>,
    },
    PinOrPassword,
    CliDirect,
}

struct InflightConnectJob {
    opts: ConnectOptions,
    origin: ConnectOrigin,
    handle: tokio::task::JoinHandle<Result<ConnectOutcome, ClientError>>,
}

fn spawn_async_connect(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    opts: ConnectOptions,
    origin: ConnectOrigin,
) -> InflightConnectJob {
    let id_clone = identity.clone();
    let opts_clone = opts.clone();
    let handle = rt.spawn(async move { connect_to_host(&id_clone, opts_clone).await });
    InflightConnectJob {
        opts,
        origin,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_connect_outcome(
    outcome: Result<ConnectOutcome, ClientError>,
    mut opts: ConnectOptions,
    origin: ConnectOrigin,
    decoder_pref: DecoderPreference,
    want_drm_prime: bool,
    dashboard: &mut DashboardState,
    known_hosts: &mut KnownHostStore,
    known_hosts_path: &std::path::Path,
    active_session: &mut Option<Arc<ActiveClientSession>>,
    active_decoder: &mut Option<DecodeWorker>,
    pending_opts: &mut Option<ConnectOptions>,
    active_preset: &mut ScenePreset,
    last_connected_opts: &mut Option<ConnectOptions>,
    gamepad_mgr: Option<&SdlGamepadManager>,
    camera_pumper: &mut crate::camera::CameraUplinkPumper,
    window: &mut sdl3::video::Window,
    client_settings: &ClientSettings,
    view_only: bool,
    cli_camera_test_pattern: bool,
    sdl_mouse: &mut SdlMouseController,
    osd_mode: &mut OsdDisplayMode,
    current_decoder_codec: &mut Option<VideoCodec>,
) {
    let preset = opts.preset;
    let is_cli_direct = matches!(origin, ConnectOrigin::CliDirect);
    match outcome {
        Ok(ConnectOutcome::Connected(sess)) => {
            match DecodeWorker::spawn(&sess, sess.negotiated_codec, decoder_pref, want_drm_prime) {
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
                    let udp_port = if sess.negotiated.host_udp_port > 0 {
                        sess.negotiated.host_udp_port as u16
                    } else {
                        opts.candidates
                            .first()
                            .map(|c| c.udp_addr.port())
                            .unwrap_or(DEFAULT_UDP_PORT)
                    };
                    known_hosts.upsert_connected(
                        sess.host_id,
                        &sess.host_name,
                        "prismlink",
                        sess.host_tcp_addr,
                        udp_port,
                        preset,
                    );
                    if let ConnectOrigin::Card {
                        wol_mac: Some(mac),
                        platform_os,
                        endpoints,
                    } = origin
                    {
                        let disc = prismlink_net::DiscoveredHost {
                            host_id: sess.host_id,
                            display_name: sess.host_name.clone(),
                            platform_os,
                            wol_mac: Some(mac),
                            endpoints,
                        };
                        known_hosts.upsert_from_discovered(&disc, preset);
                    }
                    known_hosts.update_cached_apps(
                        sess.host_id,
                        sess.negotiated
                            .apps
                            .iter()
                            .map(|a| (a.id.clone(), a.name.clone()))
                            .collect(),
                    );
                    let _ = known_hosts.save(known_hosts_path);

                    sess.apply_audio_dsp_config(settings_to_dsp_config(client_settings));
                    if cli_camera_test_pattern || client_settings.camera.enabled {
                        camera_pumper.start(
                            &sess,
                            &client_settings.camera.device,
                            client_settings.camera.width,
                            client_settings.camera.height,
                            client_settings.camera.fps,
                        );
                    }
                    sync_match_client_if_enabled(&sess, window, client_settings, preset);

                    let mut saved = opts.clone();
                    saved.expected_host_id = Some(sess.host_id);
                    saved.pairing_pin = None;
                    *last_connected_opts = Some(saved);

                    let _ = window.set_title(&format!("PrismLink — {}", sess.host_name));
                    *current_decoder_codec = Some(sess.negotiated_codec);
                    *active_decoder = Some(dec);
                    *active_session = Some(Arc::from(sess));
                    *active_preset = preset;
                    dashboard.status_banner = None;
                    dashboard.pin_prompt = None;
                    *pending_opts = None;

                    if !is_cli_direct {
                        *osd_mode = OsdDisplayMode::MicroPill;
                    }
                    sdl_mouse.set_desired(
                        !view_only && client_settings.input.mouse_mode == MouseMode::RelativeGame,
                    );
                }
                Err(e) => {
                    sess.disconnect();
                    dashboard.status_banner = Some(format!("Decoder init failed: {e}"));
                }
            }
        }
        Ok(ConnectOutcome::PinRequired {
            host_id,
            host_name,
            host_fingerprint,
            unattended_password_accepted,
        }) => {
            // TOFU pin: bind expected_host_id before prompting for PIN (M-1)
            opts.expected_host_id = Some(host_id);
            opts.pairing_pin = None;
            *pending_opts = Some(opts);
            dashboard.status_banner = None;
            dashboard.pin_prompt = Some(PinModalState {
                host_name,
                host_fingerprint,
                pin_input: String::new(),
                password_input: String::new(),
                unattended_password_accepted,
                use_password: false,
                error_msg: None,
            });
        }
        Err(e) => {
            dashboard.status_banner = None;
            if let Some(modal) = &mut dashboard.pin_prompt {
                modal.error_msg = Some(e.to_string());
            } else {
                dashboard.status_banner = Some(format!("Connection failed: {e}"));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_start_session(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    opts: ConnectOptions,
    decoder_pref: DecoderPreference,
    want_drm_prime: bool,
    dashboard: &mut DashboardState,
    known_hosts: &mut KnownHostStore,
    known_hosts_path: &std::path::Path,
    active_session: &mut Option<Arc<ActiveClientSession>>,
    active_decoder: &mut Option<DecodeWorker>,
    pending_opts: &mut Option<ConnectOptions>,
    active_preset: &mut ScenePreset,
    last_connected_opts: &mut Option<ConnectOptions>,
    gamepad_mgr: Option<&SdlGamepadManager>,
    camera_pumper: &mut crate::camera::CameraUplinkPumper,
    window: &mut sdl3::video::Window,
    client_settings: &ClientSettings,
    view_only: bool,
    cli_camera_test_pattern: bool,
    sdl_mouse: &mut SdlMouseController,
    osd_mode: &mut OsdDisplayMode,
    current_decoder_codec: &mut Option<VideoCodec>,
) {
    let outcome = rt.block_on(connect_to_host(identity, opts.clone()));
    apply_connect_outcome(
        outcome,
        opts,
        ConnectOrigin::CliDirect,
        decoder_pref,
        want_drm_prime,
        dashboard,
        known_hosts,
        known_hosts_path,
        active_session,
        active_decoder,
        pending_opts,
        active_preset,
        last_connected_opts,
        gamepad_mgr,
        camera_pumper,
        window,
        client_settings,
        view_only,
        cli_camera_test_pattern,
        sdl_mouse,
        osd_mode,
        current_decoder_codec,
    );
}

fn sync_match_client_if_enabled(
    sess: &ActiveClientSession,
    window: &sdl3::video::Window,
    settings: &ClientSettings,
    active_preset: ScenePreset,
) {
    if settings.video.resolution_mode != ResolutionMode::MatchClient {
        return;
    }
    let (pw, ph) = window.size_in_pixels();
    if pw < 64 || ph < 64 {
        return;
    }
    let target_w = pw.clamp(640, 7680) & !1;
    let target_h = ph.clamp(480, 4320) & !1;
    let mut vcfg = sess.active_video_config.read().unwrap().clone();
    if vcfg.width != target_w || vcfg.height != target_h {
        vcfg.width = target_w;
        vcfg.height = target_h;
        sess.reconfigure_stream(active_preset, vcfg, None);
    }
}

/// Non-blocking IPC connection runner that forwards live `PendingApproval` progress events and
/// aborts immediately if the Launcher sends `Cancel` / `Disconnect` / `StdinEof`.
fn run_ipc_connect_with_cancel(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    opts: ConnectOptions,
    bridge: &IpcBridge,
) -> Option<Result<ConnectOutcome, ClientError>> {
    let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel::<ConnectProgressEvent>();
    let id_clone = identity.clone();
    let handle = rt
        .spawn(async move { connect_to_host_with_progress(&id_clone, opts, Some(prog_tx)).await });
    while !handle.is_finished() {
        while let Ok(ev) = prog_rx.try_recv() {
            match ev {
                ConnectProgressEvent::PendingApproval {
                    host_name,
                    detail,
                    timeout_secs,
                } => {
                    IpcBridge::emit(&IpcEvent::PendingApproval {
                        host_name,
                        detail,
                        timeout_secs,
                    });
                }
            }
        }
        if let Some(cmd) = bridge.try_recv()
            && matches!(
                cmd,
                IpcCommand::Cancel | IpcCommand::Disconnect | IpcCommand::StdinEof
            )
        {
            handle.abort();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    while let Ok(ev) = prog_rx.try_recv() {
        let ConnectProgressEvent::PendingApproval {
            host_name,
            detail,
            timeout_secs,
        } = ev;
        IpcBridge::emit(&IpcEvent::PendingApproval {
            host_name,
            detail,
            timeout_secs,
        });
    }
    Some(
        rt.block_on(handle)
            .unwrap_or_else(|e| Err(ClientError::Config(format!("connect task failed: {e}")))),
    )
}

#[allow(clippy::too_many_arguments)]
fn disconnect_session(
    active_session: &mut Option<Arc<ActiveClientSession>>,
    active_decoder: &mut Option<DecodeWorker>,
    renderer: &mut WgpuVideoRenderer,
    audio_rt: &mut AudioRtWorker,
    clipboard_bridge: &mut ClientClipboardBridge,
    voice_typing: &mut VoiceTypingState,
    active_virtual_display_id: &mut Option<u32>,
    sdl: &sdl3::Sdl,
    window: &mut sdl3::video::Window,
    sdl_mouse: &mut SdlMouseController,
) {
    if let Some(sess) = active_session.take() {
        sess.disconnect();
    }
    *active_decoder = None;
    renderer.clear_video_frame();
    audio_rt.clear_and_stop_mic_sync();
    clipboard_bridge.reset();
    voice_typing.open = false;
    voice_typing.recording = false;
    *active_virtual_display_id = None;
    sdl_mouse.force_release(sdl, window, None, None);
    sdl_mouse.reset_all();
    let _ = window.set_title("PrismLink");
}

#[allow(clippy::too_many_arguments)]
fn run_headless_benchmark(
    rt: &tokio::runtime::Runtime,
    identity: &IdentityKeypair,
    tcp_addr: SocketAddr,
    udp_port: u16,
    pin: Option<String>,
    unattended_password: Option<String>,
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
    opts.device_policy_path =
        Some(prismlink_client_core::connector::default_host_data_dir().join("paired_devices.toml"));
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
    opts.unattended_password = unattended_password;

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
    dec.set_want_drm_prime(render_backend != RenderBackendPreference::Compatibility);
    let mut decoded_count: u32 = 0;
    let mut total_decode_us: u64 = 0;
    let mut max_decode_us: u32 = 0;
    let mut total_bytes: u64 = 0;
    let mut drm_prime_frames: u32 = 0;
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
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
                            importer.try_import(vk_dev, &df_arc, *supports_16bit, |_, _| {
                                let layout = vk_dev.create_bind_group_layout(
                                    &wgpu::BindGroupLayoutDescriptor {
                                        label: Some("headless-dmabuf-probe-bgl"),
                                        entries: &[],
                                    },
                                );
                                vk_dev.create_bind_group(&wgpu::BindGroupDescriptor {
                                    label: Some("headless-dmabuf-probe-bg"),
                                    layout: &layout,
                                    entries: &[],
                                })
                            })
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
    if w < 2 || h < 2 {
        return (0, 0, 0, 0, 0, 0, 0, 0, 0);
    }
    let w_even = w & !1;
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
                let row = &planes.plane1[y * s1..y * s1 + w_even];
                for x in (0..w_even).step_by(8) {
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
                let row = &planes.plane1[y * s1..y * s1 + w_even * 2];
                for x in (0..w_even).step_by(8) {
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
        PixelLayout::Yuv420p => {
            let (plane2, s2) = planes
                .plane2
                .map(|(p, s)| (p, s as usize))
                .unwrap_or((planes.plane1, s1));
            let center_y = planes.plane0[cy * s0 + cx];
            let center_u = planes.plane1[(cy / 2) * s1 + (cx / 2)];
            let center_v = plane2[(cy / 2) * s2 + (cx / 2)];
            let (mut min_y, mut max_y) = (255u8, 0u8);
            let (mut min_u, mut max_u) = (255u8, 0u8);
            let (mut min_v, mut max_v) = (255u8, 0u8);
            for y in (0..h).step_by(8) {
                let ry = &planes.plane0[y * s0..y * s0 + w];
                for x in (0..w).step_by(8) {
                    min_y = min_y.min(ry[x]);
                    max_y = max_y.max(ry[x]);
                }
            }
            for y in (0..(h / 2)).step_by(4) {
                let ru = &planes.plane1[y * s1..y * s1 + (w / 2)];
                let rv = &plane2[y * s2..y * s2 + (w / 2)];
                for x in (0..(w / 2)).step_by(4) {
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
    let dir = prismlink_client_core::default_client_config_dir();
    let key_path = dir.join("client_identity.key");
    if key_path.exists() {
        let raw = Zeroizing::new(std::fs::read(&key_path)?);
        if raw.len() == 32 {
            let mut seed = Zeroizing::new([0u8; 32]);
            seed.copy_from_slice(&raw);
            return Ok(IdentityKeypair::from_seed(*seed));
        }
    }
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let kp = IdentityKeypair::generate();
    let seed = Zeroizing::new(kp.seed_bytes());
    let mut rnd = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let suffix = u64::from_le_bytes(rnd);
    let tmp_path = dir.join(format!(".client_identity.key.{suffix:016x}.tmp"));
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&*seed)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, &key_path)?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }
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

    #[test]
    fn event_driven_render_gate_skips_idle_frames_and_wakes_on_video_or_input() {
        // Streaming with hidden HUD and no new video/input: MUST skip render (eliminates 1k-2k FPS spin!)
        assert!(!should_render_this_tick(
            false,
            false,
            false,
            true,
            Duration::from_millis(500)
        ));
        // Streaming with HUD visible: skips within 200ms window, refreshes once >=200ms
        assert!(!should_render_this_tick(
            false,
            false,
            true,
            true,
            Duration::from_millis(50)
        ));
        assert!(should_render_this_tick(
            false,
            false,
            true,
            true,
            Duration::from_millis(200)
        ));
        // New video frame or UI input wakes immediately even at 0ms
        assert!(should_render_this_tick(
            true,
            false,
            false,
            true,
            Duration::ZERO
        ));
        assert!(should_render_this_tick(
            false,
            true,
            false,
            true,
            Duration::ZERO
        ));
    }

    #[test]
    fn ffi_decoder_rejects_empty_and_oversized_packets() {
        let mut dec = VideoDecoder::new(VideoCodec::H264, DecoderPreference::Software)
            .expect("software H264 decoder init");
        // Empty payload rejected cleanly before FFI memcpy/av_new_packet
        assert!(dec.decode_packet(&[], 0, true).is_err());
        // Oversized (> 32 MiB) payload rejected cleanly (C-3 INT_MAX defense)
        let huge = vec![0u8; 33 * 1024 * 1024];
        assert!(dec.decode_packet(&huge, 0, true).is_err());
    }

    #[test]
    fn office_mode_hides_local_cursor_over_video_and_restores_on_hud_or_leave() {
        // Office (AbsoluteDesktop) inside active video area -> hide local OS cursor (no double cursor!)
        assert!(!compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            false,
            true,
            true,
            true,
            false
        ));
        // Hovering HUD pill in Office mode -> immediately show local OS cursor
        assert!(compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            false,
            true,
            true,
            true,
            true
        ));
        // Outside letterboxed video rect -> show local OS cursor
        assert!(compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            false,
            true,
            true,
            false,
            false
        ));
        // Pointer left window -> show local OS cursor
        assert!(compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            false,
            true,
            false,
            true,
            false
        ));
        // Window lost focus -> show local OS cursor
        assert!(compute_want_show_cursor(
            true,
            false,
            false,
            CursorMode::RemoteGame,
            false,
            true,
            true,
            true,
            false
        ));
        // Explicit DualOverlay keeps local OS cursor visible
        assert!(compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::DualOverlay,
            false,
            true,
            true,
            true,
            false
        ));
        // FPS relative mode locked -> hidden; unlocked -> shown
        assert!(!compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            true,
            false,
            true,
            true,
            false
        ));
        assert!(compute_want_show_cursor(
            true,
            false,
            true,
            CursorMode::RemoteGame,
            false,
            false,
            true,
            true,
            false
        ));
    }

    #[test]
    fn gamepad_permission_is_independent_and_observer_cannot_inject() {
        for (keyboard_mouse, gamepad) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let p = ClientSessionPermissions {
                allow_keyboard_mouse: keyboard_mouse,
                allow_gamepad: gamepad,
                ..Default::default()
            };
            assert_eq!(
                InputAccess::for_session(p, ClientControlRole::Controller),
                InputAccess {
                    keyboard_mouse,
                    gamepad
                }
            );
            assert_eq!(
                InputAccess::for_session(p, ClientControlRole::Observer),
                InputAccess::default()
            );
            assert_eq!(
                InputAccess::for_session(
                    ClientSessionPermissions {
                        view_only: true,
                        ..p
                    },
                    ClientControlRole::Controller
                ),
                InputAccess::default()
            );
        }
    }

    #[test]
    fn start_hold_only_toggles_once_until_release() {
        let mut hold = StartHold::default();
        let now = Instant::now();
        for (ms, pressed, expected) in [
            (0, true, false),
            (699, true, false),
            (700, true, true),
            (2800, true, false),
            (2900, false, false),
            (3000, true, false),
            (3700, true, true),
        ] {
            assert_eq!(
                hold.toggle(pressed, true, now + Duration::from_millis(ms)),
                expected
            );
        }
    }

    #[test]
    fn start_hold_needs_a_fresh_press_after_a_pause_or_permission_change() {
        let mut hold = StartHold::default();
        let now = Instant::now();
        assert!(!hold.toggle(true, true, now));
        assert!(hold.toggle(true, true, now + Duration::from_secs(1)));
        hold.suspend(true);
        assert!(!hold.toggle(true, true, now + Duration::from_secs(2)));
        assert!(!hold.toggle(true, false, now + Duration::from_secs(3)));
        assert!(!hold.toggle(true, true, now + Duration::from_secs(4)));
        assert!(!hold.toggle(true, true, now + Duration::from_secs(5)));
        hold.suspend(false);
        assert!(!hold.toggle(true, true, now + Duration::from_secs(6)));
        assert!(hold.toggle(true, true, now + Duration::from_secs(7)));
    }

    #[test]
    fn smart_hybrid_state_enforces_cooldown_click_deferral_and_manual_override() {
        let mut sh = SmartHybridMouseState::default();
        let t0 = Instant::now();

        // Remote enters game lock -> switches immediately on first transition when no button held.
        sh.on_remote_probe(true);
        assert_eq!(sh.desired_auto_capture(false, t0, false), Some(true));

        // Rapid flip back within 250ms cooldown is held off (prevents macOS warp suppression storm).
        sh.on_remote_probe(false);
        assert_eq!(
            sh.desired_auto_capture(true, t0 + Duration::from_millis(80), false),
            None
        );

        // After cooldown elapses -> unlocks cleanly if no button held.
        let t1 = t0 + Duration::from_millis(260);
        assert_eq!(sh.desired_auto_capture(true, t1, false), Some(false));

        // Remote locks again right while user is mid-click (button held) -> defers up to 120ms!
        let t2 = t1 + Duration::from_millis(300);
        sh.on_remote_probe(true);
        assert_eq!(sh.desired_auto_capture(false, t2, true), None);
        assert_eq!(
            sh.desired_auto_capture(false, t2 + Duration::from_millis(60), true),
            None
        );
        // If user keeps holding RMB past 120ms (3D camera orbit drag) -> engages smoothly!
        assert_eq!(
            sh.desired_auto_capture(false, t2 + Duration::from_millis(130), true),
            Some(true)
        );

        // Manual Ctrl+Alt+Shift+Z override bypasses cooldown immediately and persists until remote changes.
        let t3 = t2 + Duration::from_millis(140);
        sh.on_manual_toggle(false);
        assert_eq!(sh.desired_auto_capture(true, t3, false), Some(false));
        sh.on_remote_probe(true); // same remote state -> manual override stays!
        assert_eq!(
            sh.desired_auto_capture(false, t3 + Duration::from_millis(500), false),
            None
        );
        sh.on_remote_probe(false); // remote genuinely changed -> clears manual override
        sh.on_remote_probe(true);
        assert_eq!(
            sh.desired_auto_capture(false, t3 + Duration::from_millis(520), false),
            Some(true)
        );
    }

    #[test]
    fn sdl_mouse_controller_ignores_only_post_transition_warp_spikes() {
        let mut ctrl = SdlMouseController::default();
        let t0 = Instant::now();
        ctrl.last_transition_at = Some(t0);
        // Giant OS recenter jump right after transition -> ignored!
        assert!(ctrl.should_ignore_warp_spike(960.0, -540.0, t0 + Duration::from_millis(10)));
        // Normal fast FPS flick right after transition -> kept!
        assert!(!ctrl.should_ignore_warp_spike(85.0, -12.0, t0 + Duration::from_millis(10)));
        // Even huge motion after the 35ms guard window -> kept!
        assert!(!ctrl.should_ignore_warp_spike(960.0, -540.0, t0 + Duration::from_millis(50)));
    }

    #[test]
    fn target_display_selector_matches_name_index_and_fallbacks() {
        let displays = vec![
            LocalDisplaySpec {
                index: 0,
                name: "Built-in Retina Display".into(),
                width: 3024,
                height: 1964,
                refresh_rate_hz: 120,
                is_primary: true,
            },
            LocalDisplaySpec {
                index: 1,
                name: "DELL U2723QE".into(),
                width: 3840,
                height: 2160,
                refresh_rate_hz: 60,
                is_primary: false,
            },
        ];
        assert_eq!(resolve_target_display_index(&displays, None), Some(0));
        assert_eq!(
            resolve_target_display_index(&displays, Some("auto")),
            Some(0)
        );
        assert_eq!(
            resolve_target_display_index(&displays, Some("primary")),
            Some(0)
        );
        // Structured selector matches exact name even if index shifted
        assert_eq!(
            resolve_target_display_index(&displays, Some("display:1:DELL U2723QE")),
            Some(1)
        );
        assert_eq!(
            resolve_target_display_index(&displays, Some("display:0:DELL U2723QE")),
            Some(1)
        );
        // Numeric index & substring match
        assert_eq!(resolve_target_display_index(&displays, Some("1")), Some(1));
        assert_eq!(
            resolve_target_display_index(&displays, Some("U2723QE")),
            Some(1)
        );
        // Disconnected monitor gracefully falls back to primary
        assert_eq!(
            resolve_target_display_index(&displays, Some("display:3:LG UltraFine")),
            Some(0)
        );
    }

    #[test]
    fn resolve_video_targets_applies_match_client_match_display_and_cfr() {
        let displays = vec![
            LocalDisplaySpec {
                index: 0,
                name: "Primary 2K".into(),
                width: 2560,
                height: 1440,
                refresh_rate_hz: 144,
                is_primary: true,
            },
            LocalDisplaySpec {
                index: 1,
                name: "Secondary 4K".into(),
                width: 3840,
                height: 2160,
                refresh_rate_hz: 60,
                is_primary: false,
            },
        ];
        let mut settings = ClientSettings::default();
        settings.video.resolution_mode = ResolutionMode::MatchClient;
        settings.video.fps_mode = FpsMode::MatchDisplay;
        settings.video.frame_rate_mode = FrameRateMode::FixedCfr;

        assert_eq!(
            resolve_video_targets_for_display(&settings, &displays, 0, 1920, 1080, 60),
            (2560, 1440, 144, true)
        );
        assert_eq!(
            resolve_video_targets_for_display(&settings, &displays, 1, 1920, 1080, 60),
            (3840, 2160, 60, true)
        );
    }

    #[test]
    fn remap_hid_is_bijective_across_all_swap_combinations() {
        let mods = [0xE0u16, 0xE2, 0xE3, 0xE4, 0xE6, 0xE7];
        for swap_cmd_ctrl in [false, true] {
            for swap_opt_alt in [false, true] {
                let mut settings = ClientSettings::default();
                settings.input.swap_cmd_ctrl = swap_cmd_ctrl;
                settings.input.swap_opt_alt = swap_opt_alt;
                let mapped: HashSet<u16> = mods
                    .iter()
                    .map(|&m| remap_hid_for_input_settings(m, &settings))
                    .collect();
                assert_eq!(
                    mapped.len(),
                    mods.len(),
                    "collision for swap_cmd_ctrl={swap_cmd_ctrl}, swap_opt_alt={swap_opt_alt}"
                );
            }
        }
        // Symmetric swap_opt_alt swaps LAlt <-> LGui
        let mut opt_only = ClientSettings::default();
        opt_only.input.swap_opt_alt = true;
        assert_eq!(remap_hid_for_input_settings(0xE2, &opt_only), 0xE3);
        assert_eq!(remap_hid_for_input_settings(0xE3, &opt_only), 0xE2);
    }

    #[test]
    fn scroll_accumulator_handles_high_res_v120_and_legacy_fallback() {
        let mut acc = ScrollAccumulator::default();
        let t0 = Instant::now();

        // High-res v120: 1 detent @ 100% = 120; 0.1 trackpad swipe @ 150% = 18
        assert_eq!(
            acc.accumulate(0.0, 1.0, t0, false, 100, true),
            Some((0, 120))
        );
        assert_eq!(
            acc.accumulate(0.0, 0.1, t0 + Duration::from_millis(16), false, 150, true),
            Some((0, 18))
        );
        // Zero delta never emits a packet
        assert_eq!(
            acc.accumulate(0.0, 0.0, t0 + Duration::from_millis(32), false, 100, true),
            None
        );

        // Legacy host (non-high-res): sub-unit trackpad swipes accumulate instead of truncating to 0
        acc.reset();
        assert_eq!(acc.accumulate(0.0, 0.4, t0, false, 100, false), None);
        assert_eq!(
            acc.accumulate(0.0, 0.4, t0 + Duration::from_millis(20), false, 100, false),
            None
        );
        assert_eq!(
            acc.accumulate(0.0, 0.4, t0 + Duration::from_millis(40), false, 100, false),
            Some((0, 1))
        );
        // Reversal resets fractional remainder
        assert_eq!(
            acc.accumulate(0.0, -0.5, t0 + Duration::from_millis(60), false, 100, false),
            None
        );
        // Idle > 250ms resets remainder
        assert_eq!(
            acc.accumulate(
                0.0,
                -0.6,
                t0 + Duration::from_millis(400),
                false,
                100,
                false
            ),
            None
        );
    }
}
