use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::{Duration, Instant};

use egui_wgpu::{Renderer as EguiWgpuRenderer, RendererOptions, ScreenDescriptor};
use prismlink_client_core::{ClientChatMessage, ClientFileBrowserEntry, TelemetryHudModel};
use prismlink_media_common::{
    AudioChannelLayout, ChromaSubsampling, ColorSpace, GamepadKind, ScenePreset, StreamVideoConfig,
    VideoCodec,
};
use prismlink_protocol::{
    LinkProfileKind,
    proto::{HealthCheckItem, VideoCodecCapability},
};

use crate::fonts::build_system_cjk_font_definitions;
use crate::recorder::{CaptureEvent, SavedRecording};
use crate::theme::{HudDrawerTab, HudLocale, HudPosition, HudTheme, OsdDisplayMode};
use crate::ui::{
    ChatUiState, ConnectedGamepadInfo, FileBrowserUiState, FileTransferUiItem, InStreamUiContext,
    LocalDirEntry, VoiceInputMode, VoiceTypingState, apply_hud_theme_style, draw_chat_window,
    draw_file_browser_window, draw_in_stream_osd, draw_voice_typing_window,
};

const SNAP_W: u32 = 1280;
const SNAP_H: u32 = 720;

/// Render real offscreen GPU (`wgpu` + `egui_wgpu`) PNG screenshots of all Phase 6 in-stream HUD states
/// for mandatory visual verification of CJK typography, alignment, contrast, and light/dark themes.
pub fn render_hud_visual_snapshots(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(out_dir)?;

    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter = pollster_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .map_err(|e| format!("offscreen wgpu adapter request failed: {e}"))?;

    let (device, queue) =
        pollster_block(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| format!("offscreen wgpu device request failed: {e}"))?;

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hud-snapshot-target"),
        size: wgpu::Extent3d {
            width: SNAP_W,
            height: SNAP_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let mut telemetry = TelemetryHudModel::new(LinkProfileKind::LanDirect, 1420);
    telemetry.fps = 120.0;
    telemetry.bitrate_mbps = 48.6;
    telemetry.waterfall.capture_ms = 0.7;
    telemetry.waterfall.convert_ms = 0.5;
    telemetry.waterfall.encode_ms = 2.9;
    telemetry.waterfall.network_rtt_ms = 0.3;
    telemetry.waterfall.decode_ms = 2.1;
    telemetry.waterfall.render_ms = 0.4;
    telemetry.waterfall.audio_buffer_ms = 4.2;
    telemetry.waterfall.is_software_encoder = false;
    telemetry.fec_recovered_shards = 12;
    telemetry.audio_fec_recovered = 1;
    telemetry.packet_loss_percent = 0.04;
    for i in 0..120 {
        let jitter = ((i as f32 * 0.35).sin() * 0.75) + ((i as f32 * 0.11).cos() * 0.35);
        telemetry.push_frame_time_ms(8.1 + jitter);
    }

    let active_video = StreamVideoConfig {
        display_id: 0,
        width: 2560,
        height: 1440,
        fps: 120,
        codec: VideoCodec::Av1,
        chroma: ChromaSubsampling::Yuv420,
        color_space: ColorSpace::Bt709Sdr,
        target_bitrate_kbps: 50_000,
        intra_refresh: true,
        static_frame_downclock: false,
        constant_fps: false,
    };
    let negotiated_codecs = vec![
        VideoCodecCapability {
            codec: 3, // AV1
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
            supports_yuv444: false,
            supports_hdr10: true,
            hardware_accelerated: true,
            supports_sw_yuv444: true,
        },
        VideoCodecCapability {
            codec: 2, // HEVC
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
            supports_yuv444: false,
            supports_hdr10: true,
            hardware_accelerated: true,
            supports_sw_yuv444: true,
        },
        VideoCodecCapability {
            codec: 1, // H264
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
            supports_yuv444: false,
            supports_hdr10: false,
            hardware_accelerated: true,
            supports_sw_yuv444: true,
        },
    ];
    let health_checks = vec![
        HealthCheckItem {
            component: "kde-restricted-desktop-entry".into(),
            ok: true,
            detail: "P1 prompt-free KDE Plasma 6 active".into(),
        },
        HealthCheckItem {
            component: "drm-render-node".into(),
            ok: true,
            detail: "/dev/dri/renderD128 VA-API DRM_PRIME_2 ready".into(),
        },
    ];
    let gamepads = vec![ConnectedGamepadInfo {
        slot: 0,
        name: "DualSense Wireless Controller".into(),
        kind: GamepadKind::DualSense,
        has_imu: true,
    }];

    let cjk_fonts = build_system_cjk_font_definitions();

    struct HudSnapCase {
        filename: &'static str,
        theme: HudTheme,
        locale: HudLocale,
        osd_mode: OsdDisplayMode,
        drawer_tab: HudDrawerTab,
        position: HudPosition,
        opacity_percent: u8,
        open_voice: bool,
        open_file_browser: bool,
        open_chat: bool,
        simulate_sw_encoder: bool,
        capture: Option<CaptureEvent>,
    }

    let cases: &[HudSnapCase] = &[
        HudSnapCase {
            filename: "hud_status_dot_bottom_right_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::StatusDot,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::BottomRight,
            opacity_percent: 88,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_micropill_top_left_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopLeft,
            opacity_percent: 88,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_detailed_bar_top_center_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::DetailedBar,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopCenter,
            opacity_percent: 90,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_quick_controls_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::ExpandedControlCenter,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopCenter,
            opacity_percent: 92,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_telemetry_sw_hint_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::ExpandedControlCenter,
            drawer_tab: HudDrawerTab::AdvancedTelemetry,
            position: HudPosition::TopCenter,
            opacity_percent: 92,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: true,
        },
        HudSnapCase {
            filename: "hud_quick_controls_en_light.png",
            theme: HudTheme::Light,
            locale: HudLocale::En,
            osd_mode: OsdDisplayMode::ExpandedControlCenter,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopCenter,
            opacity_percent: 94,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_voice_typing_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopRight,
            opacity_percent: 88,
            open_voice: true,
            open_file_browser: false,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_file_browser_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopLeft,
            opacity_percent: 90,
            open_voice: false,
            open_file_browser: true,
            open_chat: false,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_chat_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopLeft,
            opacity_percent: 90,
            open_voice: false,
            open_file_browser: false,
            open_chat: true,
            capture: None,
            simulate_sw_encoder: false,
        },
        HudSnapCase {
            filename: "hud_recording_empty_zh_dark.png",
            theme: HudTheme::Dark,
            locale: HudLocale::ZhCn,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopLeft,
            opacity_percent: 92,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            simulate_sw_encoder: false,
            capture: Some(CaptureEvent::Recording(Ok(None))),
        },
        HudSnapCase {
            filename: "hud_recording_saved_en_light.png",
            theme: HudTheme::Light,
            locale: HudLocale::En,
            osd_mode: OsdDisplayMode::MicroPill,
            drawer_tab: HudDrawerTab::QuickControls,
            position: HudPosition::TopLeft,
            opacity_percent: 92,
            open_voice: false,
            open_file_browser: false,
            open_chat: false,
            simulate_sw_encoder: false,
            capture: Some(CaptureEvent::Recording(Ok(Some(SavedRecording {
                path: "/home/demo/Videos/PrismLink/prismlink-recording-1797740985000000000.mkv"
                    .into(),
                frames: 900,
                bytes: 9_568_321,
            })))),
        },
    ];

    for case in cases {
        let filename = case.filename;
        let theme = case.theme;
        let locale = case.locale;
        let osd_mode = case.osd_mode;
        let mut case_telemetry = telemetry.clone();
        if case.simulate_sw_encoder {
            case_telemetry.fps = 58.4;
            case_telemetry.waterfall.capture_ms = 1.1;
            case_telemetry.waterfall.convert_ms = 1.6;
            case_telemetry.waterfall.encode_ms = 8.4;
            case_telemetry.waterfall.network_rtt_ms = 0.3;
            case_telemetry.waterfall.decode_ms = 1.6;
            case_telemetry.waterfall.render_ms = 0.4;
            case_telemetry.waterfall.is_software_encoder = true;
        }
        let egui_ctx = egui::Context::default();
        if let Some(defs) = &cjk_fonts {
            egui_ctx.set_fonts(defs.clone());
        }
        apply_hud_theme_style(&egui_ctx, theme);
        let mut egui_renderer = EguiWgpuRenderer::new(&device, format, RendererOptions::default());

        let mut drawer_tab = case.drawer_tab;
        let mut show_health = false;
        let mut pending_power_confirm = None;
        let sample_transfers = vec![
            FileTransferUiItem {
                transfer_id: 1,
                direction: "upload".into(),
                filename: "design-spec-v2.pdf".into(),
                transferred_bytes: 1_840_000,
                total_bytes: 1_840_000,
                status: "SHA-256 OK".into(),
                completed: true,
                failed: false,
            },
            FileTransferUiItem {
                transfer_id: 2,
                direction: "download".into(),
                filename: "capture-hdr10.mkv".into(),
                transferred_bytes: 34_600_000,
                total_bytes: 52_000_000,
                status: "42.8 MB/s".into(),
                completed: false,
                failed: false,
            },
        ];
        let mut voice_typing = VoiceTypingState {
            open: case.open_voice,
            text_input: "你好 PrismLink，实时低延迟语音听写测试".to_owned(),
            recording: false,
            status: Some("已就绪 · 按 Enter 注入焦点".to_owned()),
            asr_available: true,
        };
        let mut file_browser = FileBrowserUiState {
            open: case.open_file_browser,
            local_dir: std::path::PathBuf::from("/home/dev/Projects"),
            local_entries: vec![
                LocalDirEntry {
                    name: "PrismLink".into(),
                    full_path: std::path::PathBuf::from("/home/dev/Projects/PrismLink"),
                    is_dir: true,
                    size_bytes: 0,
                },
                LocalDirEntry {
                    name: "design-spec-v2.pdf".into(),
                    full_path: std::path::PathBuf::from("/home/dev/Projects/design-spec-v2.pdf"),
                    is_dir: false,
                    size_bytes: 1_840_000,
                },
            ],
            remote_path: "Downloads".into(),
            remote_root_label: "linux-host".into(),
            remote_entries: vec![
                ClientFileBrowserEntry {
                    name: "Screenshots".into(),
                    rel_path: "Downloads/Screenshots".into(),
                    is_dir: true,
                    size_bytes: 0,
                    modified_unix_secs: 0,
                },
                ClientFileBrowserEntry {
                    name: "capture-hdr10.mkv".into(),
                    rel_path: "Downloads/capture-hdr10.mkv".into(),
                    is_dir: false,
                    size_bytes: 52_000_000,
                    modified_unix_secs: 0,
                },
            ],
            new_folder_name: String::new(),
            manual_upload_path: String::new(),
            confirm_delete_path: None,
            status: Some("已连接远端文件系统 · 支持断点续传".into()),
            loading_remote: false,
        };
        let mut chat_state = ChatUiState {
            open: case.open_chat,
            input: String::new(),
            messages: vec![
                ClientChatMessage {
                    message_id: 1,
                    sender_name: "linux-host".into(),
                    from_host: true,
                    text: "你好！已允许本次远控连接，需要切换显示器请直接操作。".into(),
                    timestamp_unix: 14 * 3600 + 22 * 60,
                },
                ClientChatMessage {
                    message_id: 2,
                    sender_name: "Me".into(),
                    from_host: false,
                    text: "收到，正在检查 1440p 120Hz 串流和文件传输速率。".into(),
                    timestamp_unix: 14 * 3600 + 23 * 60,
                },
            ],
            self_message_ids: std::collections::HashSet::from([2]),
            unread_count: 0,
        };
        let compact_hud_mode = match osd_mode {
            OsdDisplayMode::StatusDot | OsdDisplayMode::MicroPill | OsdDisplayMode::DetailedBar => {
                osd_mode
            }
            _ => OsdDisplayMode::MicroPill,
        };

        // Run 3 layout passes with 0.5s steps so egui settles exact area dimensions and completes
        // all area fade-in animations (100% opacity) while uploading every pass's font-atlas delta.
        let mut last_output = None;
        for pass in 0..3 {
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(SNAP_W as f32, SNAP_H as f32),
                )),
                time: Some(pass as f64 * 0.5),
                ..Default::default()
            };
            let now = Instant::now() + Duration::from_secs(1);
            let clipboard_lbl = if locale.is_zh() {
                "已同步 248B"
            } else {
                "Synced 248B"
            };
            let out = egui_ctx.run(raw_input, |ctx| {
                let default_control_state = prismlink_client_core::ClientControlState::default();
                let ui_ctx = InStreamUiContext {
                    active_preset: ScenePreset::FpsEsports,
                    active_video: &active_video,
                    active_audio_layout: AudioChannelLayout::Surround51,
                    audio_muted: false,
                    audio_volume: 1.15,
                    host_speakers_muted: true,
                    voice_mode: VoiceInputMode::PushToTalk,
                    mic_transmitting: true,
                    mic_rms_dbfs: -28.0,
                    aec_enabled: true,
                    aec_backend: "webrtc-aec3",
                    clipboard_sync_enabled: true,
                    clipboard_status: clipboard_lbl,
                    voice_typing_open: voice_typing.open,
                    file_browser_open: file_browser.open,
                    files_allowed: true,
                    active_virtual_display_id: Some(1),
                    mouse_captured: false,
                    mouse_mode: prismlink_client_core::MouseMode::SmartHybrid,
                    view_only: false,
                    host_session_permissions:
                        prismlink_client_core::ClientSessionPermissions::default(),
                    control_state: &default_control_state,
                    can_show_launcher: true,
                    camera_active: true,
                    camera_frames_sent: 184,
                    active_file_transfers: &sample_transfers,
                    pending_file_offers: &[],
                    pending_power_confirm: &mut pending_power_confirm,
                    power_status: None,
                    decoder_backend: "vaapi-drm-prime",
                    render_path_label: "Zero-Copy DMA-BUF (NV12)",
                    negotiated_codecs: &negotiated_codecs,
                    host_displays: &[],
                    open_secondary_displays: &[],
                    local_displays: &[],
                    active_local_display_idx: 0,
                    supports_constant_fps: true,
                    scroll_sensitivity_percent: 100,
                    macos_accessibility_needed: false,
                    privacy_black_screen: false,
                    privacy_supported: true,
                    privacy_status_detail: "",
                    host_health_checks: &health_checks,
                    gamepads: &gamepads,
                    show_health_drawer: &mut show_health,
                    hud_theme: theme,
                    hud_locale: locale,
                    hud_position: case.position,
                    hud_opacity_percent: u32::from(case.opacity_percent),
                    compact_hud_mode,
                    drawer_tab: &mut drawer_tab,
                    is_recording: false,
                    recording_elapsed_secs: 0,
                    screenshot_busy: false,
                    capture_status: None,
                    chat_open: chat_state.open,
                    chat_unread: 0,
                    whiteboard_active: false,
                    host_platform: prismlink_protocol::proto::PlatformOs::Linux,
                    video_rotation_quarter_turns: 0,
                    android_touch_swipe_mode: false,
                    hotkey_hint: if locale.is_zh() {
                        "快捷键：Ctrl+Alt+Shift+P 展开面板 · Ctrl+Alt+Shift+V 语音听写 · Ctrl+Alt+Shift+Z 锁定鼠标 · Ctrl+Alt+Shift+Q 断开"
                    } else {
                        "Hotkeys: Ctrl+Alt+Shift+P HUD · Ctrl+Alt+Shift+V Voice Type · Ctrl+Alt+Shift+Z Mouse Lock · Ctrl+Alt+Shift+Q Disconnect"
                    },
                };
                let _ = draw_in_stream_osd(ctx, osd_mode, &mut case_telemetry, ui_ctx, now);
                if let Some(result) = &case.capture {
                    let (title, body) = result.message(locale.is_zh());
                    let _ = crate::ui::draw_notification_toast(
                        ctx, title, &body, false, "top_right", case.position.as_str(), false, theme, locale,
                    );
                }
                if voice_typing.open {
                    let _ = draw_voice_typing_window(ctx, &mut voice_typing, theme, locale, false);
                }
                if file_browser.open {
                    let _ = draw_file_browser_window(
                        ctx,
                        &mut file_browser,
                        &sample_transfers,
                        theme,
                        locale,
                    );
                }
                if chat_state.open {
                    let _ = draw_chat_window(ctx, &mut chat_state, theme, locale);
                }
            });
            for (id, delta) in &out.textures_delta.set {
                egui_renderer.update_texture(&device, &queue, *id, delta);
            }
            if pass < 2 {
                for id in &out.textures_delta.free {
                    egui_renderer.free_texture(id);
                }
            }
            last_output = Some(out);
        }

        let full_output = last_output.unwrap();
        let primitives = egui_ctx.tessellate(full_output.shapes, 1.0);
        let screen_desc = ScreenDescriptor {
            size_in_pixels: [SNAP_W, SNAP_H],
            pixels_per_point: 1.0,
        };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hud-snapshot-encoder"),
        });
        egui_renderer.update_buffers(&device, &queue, &mut encoder, &primitives, &screen_desc);

        // Simulated desktop game/office canvas background
        let bg = match theme {
            HudTheme::Dark => wgpu::Color {
                r: 0.035,
                g: 0.045,
                b: 0.070,
                a: 1.0,
            },
            HudTheme::Light => wgpu::Color {
                r: 0.14,
                g: 0.17,
                b: 0.22,
                a: 1.0,
            },
        };
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hud-snapshot-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(bg),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut pass_static = pass.forget_lifetime();
            egui_renderer.render(&mut pass_static, &primitives, &screen_desc);
        }

        let bytes_per_row = (SNAP_W * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hud-snapshot-readback"),
            size: u64::from(bytes_per_row) * u64::from(SNAP_H),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(SNAP_H),
                },
            },
            wgpu::Extent3d {
                width: SNAP_W,
                height: SNAP_H,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()??;

        let mapped = slice.get_mapped_range();
        let mut packed = Vec::with_capacity((SNAP_W * SNAP_H * 4) as usize);
        for row in 0..SNAP_H as usize {
            let start = row * bytes_per_row as usize;
            packed.extend_from_slice(&mapped[start..start + (SNAP_W as usize * 4)]);
        }
        drop(mapped);
        readback.unmap();

        for id in &full_output.textures_delta.free {
            egui_renderer.free_texture(id);
        }

        let out_path = out_dir.join(filename);
        let file = File::create(&out_path)?;
        let mut png_enc = png::Encoder::new(BufWriter::new(file), SNAP_W, SNAP_H);
        png_enc.set_color(png::ColorType::Rgba);
        png_enc.set_depth(png::BitDepth::Eight);
        let mut writer = png_enc.write_header()?;
        writer.write_image_data(&packed)?;
    }

    Ok(())
}

fn pollster_block<F: std::future::Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current_thread for offscreen wgpu");
    rt.block_on(fut)
}
