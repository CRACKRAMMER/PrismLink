use std::time::Instant;

use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, Vec2};
use prismlink_client_core::{TelemetryHudModel, ThrottledNumericReadout, UnifiedHostCard};
use prismlink_media_common::{
    AudioChannelLayout, ChromaSubsampling, ColorSpace, GamepadKind, ScenePreset, StreamVideoConfig,
    VideoCodec,
};
use prismlink_net::format_mac;
use prismlink_protocol::{
    LinkProfileKind,
    proto::{HealthCheckItem, RemotePowerAction, SpecialKeyAction, VideoCodecCapability},
};

use crate::theme::{
    HudDrawerTab, HudLocale, HudPalette, HudPosition, HudTheme, OsdDisplayMode,
    PrecisionTelemetryPalette, RgbColor,
};

fn c32(c: RgbColor, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, alpha)
}

/// Prism Family custom vector checkbox for `egui`:
/// 16x16 rounded-5px box with crisp border contrast in both Dark/Light themes and an optically
/// centered pure-white anti-aliased polyline checkmark (never clipped or misaligned).
fn prism_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: impl Into<egui::WidgetText>,
    enabled: bool,
    pal: HudPalette,
) -> egui::Response {
    let widget_text: egui::WidgetText = label.into();
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, mut resp) =
                ui.allocate_exact_size(Vec2::new(16.0, 16.0), egui::Sense::click());
            let label_resp = ui.add(egui::Label::new(widget_text).sense(egui::Sense::click()));
            if resp.clicked() || label_resp.clicked() {
                *checked = !*checked;
                resp.mark_changed();
            }
            let hovered = resp.hovered() || label_resp.hovered();
            let alpha = if enabled { 255 } else { 115 };
            let painter = ui.painter();
            if *checked {
                painter.rect_filled(rect, CornerRadius::same(4), c32(pal.accent, alpha));
                if hovered && enabled {
                    painter.rect_stroke(
                        rect.expand(1.0),
                        CornerRadius::same(5),
                        Stroke::new(1.2, c32(pal.accent, 180)),
                        egui::StrokeKind::Outside,
                    );
                }
                // Optically centered checkmark inside 16x16 box (padding ~3.5px on every side)
                let p0 = Pos2::new(rect.left() + 3.6, rect.top() + 8.2);
                let p1 = Pos2::new(rect.left() + 6.7, rect.top() + 11.4);
                let p2 = Pos2::new(rect.left() + 12.4, rect.top() + 4.9);
                let stroke = Stroke::new(2.0, c32(pal.accent_fg, alpha));
                painter.line_segment([p0, p1], stroke);
                painter.line_segment([p1, p2], stroke);
            } else {
                painter.rect_filled(rect, CornerRadius::same(4), c32(pal.canvas_bg, alpha));
                let border_color = if hovered && enabled {
                    c32(pal.accent, 230)
                } else {
                    c32(pal.text_muted, 185)
                };
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.4, border_color),
                    egui::StrokeKind::Inside,
                );
            }
            resp.union(label_resp)
        })
        .inner
    })
    .inner
}

/// Summary of a locally attached SDL3 gamepad slot shown in the Control Center.
#[derive(Debug, Clone)]
pub struct ConnectedGamepadInfo {
    pub slot: u8,
    pub name: String,
    pub kind: GamepadKind,
    pub has_imu: bool,
}

/// Client uplink voice mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceInputMode {
    Muted,
    PushToTalk,
    Vad,
    OpenMic,
}

/// Active or completed file transfer progress entry displayed inside the Control Center.
#[derive(Debug, Clone)]
pub struct FileTransferUiItem {
    pub transfer_id: u64,
    pub direction: String,
    pub filename: String,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub status: String,
    pub completed: bool,
    pub failed: bool,
}

/// Floating Voice Typing / Local ASR Dictation dialog state.
#[derive(Debug, Clone, Default)]
pub struct VoiceTypingState {
    pub open: bool,
    pub text_input: String,
    pub recording: bool,
    pub status: Option<String>,
    pub asr_available: bool,
}

/// Live stream state snapshot passed into `draw_in_stream_osd`.
pub struct InStreamUiContext<'a> {
    pub active_preset: ScenePreset,
    pub active_video: &'a StreamVideoConfig,
    pub active_audio_layout: AudioChannelLayout,
    pub audio_muted: bool,
    pub audio_volume: f32,
    pub host_speakers_muted: bool,
    pub voice_mode: VoiceInputMode,
    pub mic_transmitting: bool,
    pub mic_rms_dbfs: f32,
    pub aec_enabled: bool,
    pub aec_backend: &'a str,
    pub clipboard_sync_enabled: bool,
    pub clipboard_status: &'a str,
    pub voice_typing_open: bool,
    pub active_virtual_display_id: Option<u32>,
    pub mouse_captured: bool,
    pub view_only: bool,
    pub camera_active: bool,
    pub camera_frames_sent: u64,
    pub active_file_transfers: &'a [FileTransferUiItem],
    pub file_path_input: &'a mut String,
    pub pending_power_confirm: &'a mut Option<RemotePowerAction>,
    pub power_status: Option<&'a str>,
    pub decoder_backend: &'a str,
    pub render_path_label: &'a str,
    pub negotiated_codecs: &'a [VideoCodecCapability],
    pub host_health_checks: &'a [HealthCheckItem],
    pub gamepads: &'a [ConnectedGamepadInfo],
    pub show_health_drawer: &'a mut bool,
    pub hud_theme: HudTheme,
    pub hud_locale: HudLocale,
    pub hud_position: HudPosition,
    pub hud_opacity_percent: u32,
    pub compact_hud_mode: OsdDisplayMode,
    pub drawer_tab: &'a mut HudDrawerTab,
}

/// Actions emitted by the Precision Telemetry Dark 2.0 UI to the SDL3/session controller.
#[derive(Debug, Clone)]
pub enum UiAction {
    ConnectDirect {
        addr: String,
        udp_port: u16,
        preset: ScenePreset,
        codec: VideoCodec,
        audio_layout: AudioChannelLayout,
        prefer_hdr10: bool,
        prefer_yuv444: bool,
    },
    ConnectCard {
        card: UnifiedHostCard,
        preset: ScenePreset,
        codec: VideoCodec,
        audio_layout: AudioChannelLayout,
        prefer_hdr10: bool,
        prefer_yuv444: bool,
    },
    WakeOnLan {
        display_name: String,
        mac: [u8; 6],
    },
    SubmitPin(String),
    CancelPin,
    RefreshDiscovery,
    SwitchPreset(ScenePreset),
    SwitchCodec(VideoCodec),
    SetBitrateKbps(u32),
    ToggleHdr10(bool),
    ToggleYuv444(bool),
    SwitchAudioLayout(AudioChannelLayout),
    SetAudioMuted(bool),
    SetAudioVolume(f32),
    SetHostSpeakersMuted(bool),
    SetVoiceMode(VoiceInputMode),
    SetAecEnabled(bool),
    SetClipboardSync(bool),
    ToggleVoiceTypingWindow,
    SendAsrText(String),
    ToggleAsrMicRecord,
    CreateVirtualDisplay {
        width: u32,
        height: u32,
        refresh_mhz: u32,
        hdr: bool,
    },
    DestroyVirtualDisplay,
    ToggleViewOnly(bool),
    ToggleCameraUplink(bool),
    SendSpecialKey(SpecialKeyAction),
    SendRemotePower {
        action: RemotePowerAction,
        dry_run: bool,
    },
    SendFilePath(String),
    CancelFileTransfer(u64),
    TestGamepadRumble(u8),
    RequestIdr,
    ToggleMouseCapture,
    SetOsdMode(OsdDisplayMode),
    SetHudPosition(HudPosition),
    SetHudOpacity(u32),
    Disconnect,
}

pub struct DashboardState {
    pub direct_addr: String,
    pub direct_udp_port: u16,
    pub selected_preset: ScenePreset,
    pub selected_codec: VideoCodec,
    pub selected_audio_layout: AudioChannelLayout,
    pub prefer_hdr10: bool,
    pub prefer_yuv444: bool,
    pub host_cards: Vec<UnifiedHostCard>,
    pub status_banner: Option<String>,
    pub pin_prompt: Option<PinModalState>,
}

pub struct PinModalState {
    pub host_name: String,
    pub host_fingerprint: String,
    pub pin_input: String,
    pub error_msg: Option<String>,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self {
            direct_addr: format!("127.0.0.1:{}", prismlink_net::DEFAULT_TCP_PORT),
            direct_udp_port: prismlink_net::DEFAULT_UDP_PORT,
            selected_preset: ScenePreset::FpsEsports,
            selected_codec: VideoCodec::Hevc,
            selected_audio_layout: AudioChannelLayout::Stereo20,
            prefer_hdr10: false,
            prefer_yuv444: false,
            host_cards: Vec::new(),
            status_banner: None,
            pin_prompt: None,
        }
    }
}

/// Configure `egui` with PrismLink Design System v2 tokens (Obsidian Dark / Alabaster Light).
pub fn apply_hud_theme_style(ctx: &egui::Context, theme: HudTheme) {
    let pal = HudPalette::for_theme(theme);
    let mut visuals = match theme {
        HudTheme::Dark => egui::Visuals::dark(),
        HudTheme::Light => egui::Visuals::light(),
    };
    visuals.window_fill = c32(pal.surface_bg, 246);
    visuals.panel_fill = c32(pal.canvas_bg, 255);
    visuals.faint_bg_color = c32(pal.elevated_bg, 235);
    visuals.extreme_bg_color = match theme {
        HudTheme::Dark => c32(pal.canvas_bg, 255),
        HudTheme::Light => c32(pal.hairline, 185),
    };
    visuals.slider_trailing_fill = true;
    visuals.window_stroke = Stroke::new(1.0, c32(pal.hairline, 255));
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c32(pal.hairline, 230));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, c32(pal.text_primary, 255));
    visuals.widgets.inactive.bg_fill = c32(pal.elevated_bg, 225);
    visuals.widgets.inactive.weak_bg_fill = c32(pal.elevated_bg, 210);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, c32(pal.hairline, 235));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, c32(pal.text_primary, 245));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.bg_fill = c32(pal.elevated_bg, 255);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, c32(pal.accent, 210));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, c32(pal.text_primary, 255));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    visuals.widgets.active.bg_fill = c32(pal.accent, 55);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, c32(pal.accent, 255));
    visuals.widgets.active.corner_radius = CornerRadius::same(7);
    visuals.selection.bg_fill = c32(pal.accent, 48);
    visuals.selection.stroke = Stroke::new(1.0, c32(pal.accent, 255));
    ctx.set_visuals(visuals);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
    });
}

fn audio_layout_short(layout: AudioChannelLayout) -> &'static str {
    match layout {
        AudioChannelLayout::Stereo20 => "2.0",
        AudioChannelLayout::Surround51 => "5.1",
        AudioChannelLayout::Surround71 => "7.1",
    }
}

fn codec_from_proto_i32(c: i32) -> VideoCodec {
    match c {
        1 => VideoCodec::H264,
        3 => VideoCodec::Av1,
        _ => VideoCodec::Hevc,
    }
}

/// Draw the launch Dashboard (shown only when not actively streaming).
pub fn draw_dashboard(ctx: &egui::Context, state: &mut DashboardState) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let online_count = state.host_cards.iter().filter(|c| c.online).count();
    let offline_count = state.host_cards.len().saturating_sub(online_count);

    egui::TopBottomPanel::top("prism_top_bar")
        .frame(
            egui::Frame::new()
                .fill(c32(PrecisionTelemetryPalette::CARD_SURFACE, 255))
                .inner_margin(egui::Margin::symmetric(16, 10))
                .stroke(Stroke::new(
                    1.0,
                    c32(PrecisionTelemetryPalette::HAIRLINE_BORDER, 255),
                )),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("PRISMLINK")
                        .strong()
                        .size(16.0)
                        .color(c32(PrecisionTelemetryPalette::PRISM_ACCENT_CYAN, 255)),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "{online_count} Online · {offline_count} Saved Offline"
                    ))
                    .monospace()
                    .color(Color32::from_gray(190)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh LAN + Tailscale").clicked() {
                        actions.push(UiAction::RefreshDiscovery);
                    }
                });
            });
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(c32(PrecisionTelemetryPalette::CANVAS_BG, 255))
                .inner_margin(egui::Margin::same(20)),
        )
        .show(ctx, |ui| {
            // Quick Direct Connect + Stream Configuration Card
            egui::Frame::new()
                .fill(c32(PrecisionTelemetryPalette::CARD_SURFACE, 255))
                .corner_radius(CornerRadius::same(8))
                .stroke(Stroke::new(
                    1.0,
                    c32(PrecisionTelemetryPalette::HAIRLINE_BORDER, 255),
                ))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("QUICK CONNECT & STREAM PROFILE")
                            .monospace()
                            .size(11.0)
                            .color(Color32::from_gray(150)),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Host TCP:");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.direct_addr)
                                .desired_width(180.0)
                                .font(FontId::monospace(13.0)),
                        );
                        ui.label("Codec:");
                        egui::ComboBox::from_id_salt("codec_sel")
                            .width(72.0)
                            .selected_text(format!("{:?}", state.selected_codec))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::Hevc,
                                    "HEVC",
                                );
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::H264,
                                    "H.264",
                                );
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::Av1,
                                    "AV1",
                                );
                            });
                        ui.label("Audio:");
                        egui::ComboBox::from_id_salt("audio_sel")
                            .width(68.0)
                            .selected_text(audio_layout_short(state.selected_audio_layout))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Stereo20,
                                    "2.0 Stereo",
                                );
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Surround51,
                                    "5.1 Surround",
                                );
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Surround71,
                                    "7.1 Surround",
                                );
                            });
                        if ui
                            .button(
                                egui::RichText::new("Connect")
                                    .strong()
                                    .color(c32(PrecisionTelemetryPalette::LINK_LAN_EMERALD, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ConnectDirect {
                                addr: state.direct_addr.clone(),
                                udp_port: state.direct_udp_port,
                                preset: state.selected_preset,
                                codec: state.selected_codec,
                                audio_layout: state.selected_audio_layout,
                                prefer_hdr10: state.prefer_hdr10,
                                prefer_yuv444: state.prefer_yuv444,
                            });
                        }
                    });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let prev = state.selected_preset;
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::FpsEsports,
                            "FPS Esports (1440p 120Hz)",
                        );
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::Studio444,
                            "Studio 4:4:4 (Sharp Text)",
                        );
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::MobileEco,
                            "Mobile / DERP Eco (1080p 60Hz)",
                        );
                        if state.selected_preset != prev {
                            state.prefer_yuv444 = state.selected_preset == ScenePreset::Studio444;
                        }
                        ui.separator();
                        let dash_pal = HudPalette::for_theme(HudTheme::Dark);
                        prism_checkbox(
                            ui,
                            &mut state.prefer_hdr10,
                            "HDR",
                            true,
                            dash_pal,
                        );
                        prism_checkbox(
                            ui,
                            &mut state.prefer_yuv444,
                            "YUV 4:4:4",
                            true,
                            dash_pal,
                        )
                        .on_hover_text(
                            "Uses HW 4:4:4 when Host GPU supports it; otherwise automatically negotiates SW 4:4:4 (<=60fps + static-frame downclock + symmetric client SW decode).",
                        );
                    });
                });

            if let Some(msg) = &state.status_banner {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(msg)
                        .monospace()
                        .color(c32(PrecisionTelemetryPalette::LINK_DERP_AMBER, 255)),
                );
            }

            ui.add_space(14.0);
            ui.label(
                egui::RichText::new("DISCOVERED & SAVED HOSTS (LAN mDNS · TAILSCALE · WOL)")
                    .monospace()
                    .size(11.0)
                    .color(Color32::from_gray(150)),
            );
            ui.add_space(6.0);

            if state.host_cards.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "No LAN/Tailscale hosts discovered yet. Click 'Refresh LAN + Tailscale' or use Quick Connect above.",
                    )
                    .color(Color32::from_gray(135)),
                );
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for card in &state.host_cards {
                        egui::Frame::new()
                            .fill(c32(PrecisionTelemetryPalette::CARD_SURFACE, 255))
                            .corner_radius(CornerRadius::same(8))
                            .stroke(Stroke::new(
                                1.0,
                                c32(PrecisionTelemetryPalette::HAIRLINE_BORDER, 255),
                            ))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(&card.display_name)
                                                    .strong()
                                                    .size(14.5),
                                            );
                                            if !card.online {
                                                ui.label(
                                                    egui::RichText::new("○ Offline")
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(Color32::from_gray(135)),
                                                );
                                            } else {
                                                if card.has_lan {
                                                    ui.label(
                                                        egui::RichText::new("● LAN Direct")
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(c32(
                                                                PrecisionTelemetryPalette::LINK_LAN_EMERALD,
                                                                255,
                                                            )),
                                                    );
                                                }
                                                if card.has_tailscale_p2p {
                                                    ui.label(
                                                        egui::RichText::new("● Tailscale P2P")
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(c32(
                                                                PrecisionTelemetryPalette::LINK_TAILSCALE_CYAN,
                                                                255,
                                                            )),
                                                    );
                                                }
                                                if let Some(derp) = &card.derp_region {
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "● DERP ({derp})"
                                                        ))
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(c32(
                                                            PrecisionTelemetryPalette::LINK_DERP_AMBER,
                                                            255,
                                                        )),
                                                    );
                                                }
                                            }
                                        });
                                        let mac_str = card
                                            .wol_mac
                                            .map(|m| format!(" · WoL {}", format_mac(m)))
                                            .unwrap_or_default();
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} | {} | {} endpoints{}",
                                                card.host_id.short_fingerprint(),
                                                card.platform_os,
                                                card.endpoints.len(),
                                                mac_str
                                            ))
                                            .monospace()
                                            .size(11.0)
                                            .color(Color32::from_gray(155)),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if !card.endpoints.is_empty()
                                                && ui
                                                    .button(
                                                        egui::RichText::new("Connect").color(
                                                            if card.online {
                                                                c32(
                                                                    PrecisionTelemetryPalette::LINK_LAN_EMERALD,
                                                                    255,
                                                                )
                                                            } else {
                                                                Color32::from_gray(180)
                                                            },
                                                        ),
                                                    )
                                                    .clicked()
                                            {
                                                actions.push(UiAction::ConnectCard {
                                                    card: card.clone(),
                                                    preset: state.selected_preset,
                                                    codec: state.selected_codec,
                                                    audio_layout: state.selected_audio_layout,
                                                    prefer_hdr10: state.prefer_hdr10,
                                                    prefer_yuv444: state.prefer_yuv444,
                                                });
                                            }
                                            if let Some(mac) = card.wol_mac
                                                && !card.online
                                                && ui
                                                    .button(
                                                        egui::RichText::new("Wake (WoL)").color(
                                                            c32(
                                                                PrecisionTelemetryPalette::LINK_DERP_AMBER,
                                                                255,
                                                            ),
                                                        ),
                                                    )
                                                    .clicked()
                                            {
                                                actions.push(UiAction::WakeOnLan {
                                                    display_name: card.display_name.clone(),
                                                    mac,
                                                });
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            }
        });

    // 6-digit PIN pairing modal (mutually exclusive with Host input forwarding)
    if let Some(modal) = &mut state.pin_prompt {
        let mut submit_pin = None;
        let mut cancelled = false;
        egui::Window::new("Host Pairing PIN Required")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Host: {}  (Fingerprint: {})",
                    modal.host_name, modal.host_fingerprint
                ));
                ui.add_space(6.0);
                ui.label("Enter the 6-digit pairing PIN displayed by prismlink-host:");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut modal.pin_input)
                        .char_limit(6)
                        .desired_width(140.0)
                        .font(FontId::monospace(18.0)),
                );
                if let Some(err) = &modal.error_msg {
                    ui.label(
                        egui::RichText::new(err)
                            .color(c32(PrecisionTelemetryPalette::LINK_DERP_AMBER, 255)),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Pair & Connect").clicked()
                        || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        submit_pin = Some(modal.pin_input.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                });
            });
        if let Some(pin) = submit_pin {
            actions.push(UiAction::SubmitPin(pin));
        } else if cancelled {
            actions.push(UiAction::CancelPin);
        }
    }

    actions
}

/// Draw the in-stream Magnetic MicroPill OR Expanded Precision Telemetry Control Center 2.0.
///
/// NOTE: Caller MUST NOT call this function at all when `mode == OsdDisplayMode::Hidden`
/// (guarantees zero egui CPU/GPU pass overhead in Zen gaming mode).
pub fn draw_in_stream_osd(
    ctx: &egui::Context,
    mode: OsdDisplayMode,
    telemetry: &mut TelemetryHudModel,
    stream_ctx: InStreamUiContext<'_>,
    now: Instant,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let readout: ThrottledNumericReadout = telemetry.throttled_readout(now);
    let pal = HudPalette::for_theme(stream_ctx.hud_theme);
    let zh = stream_ctx.hud_locale.is_zh();
    let badge_rgb = pal.link_color(telemetry.link_kind);
    let badge_label = match (telemetry.link_kind, zh) {
        (LinkProfileKind::LanDirect, true) => "LAN 直连",
        (LinkProfileKind::TailscaleP2p, true) => "Tailscale P2P",
        (LinkProfileKind::TailscaleDerp, true) => "DERP 中继",
        (k, false) => PrecisionTelemetryPalette::link_badge_label(k),
    };

    let active_codec = stream_ctx.active_video.codec;
    let active_cap = stream_ctx
        .negotiated_codecs
        .iter()
        .find(|vc| codec_from_proto_i32(vc.codec) == active_codec);
    let supports_hdr10 = active_cap.is_some_and(|c| c.supports_hdr10);
    let supports_hw_444 = active_cap.is_some_and(|c| c.supports_yuv444);
    let supports_sw_444 = active_cap.is_some_and(|c| c.supports_sw_yuv444);
    let is_hdr10_active = stream_ctx.active_video.color_space == ColorSpace::Bt2020Hdr10;
    let is_444_active = stream_ctx.active_video.chroma == ChromaSubsampling::Yuv444;

    let (anchor_align, anchor_offset) = stream_ctx.hud_position.egui_anchor();
    let compact_alpha = pal.scaled_alpha(stream_ctx.hud_opacity_percent, stream_ctx.mouse_captured);
    let text_alpha = if stream_ctx.mouse_captured {
        ((stream_ctx.hud_opacity_percent.clamp(30, 100) as f32 / 100.0) * 215.0)
            .round()
            .clamp(110.0, 255.0) as u8
    } else {
        255
    };
    let collapse_target = match stream_ctx.compact_hud_mode {
        OsdDisplayMode::StatusDot | OsdDisplayMode::MicroPill | OsdDisplayMode::DetailedBar => {
            stream_ctx.compact_hud_mode
        }
        _ => OsdDisplayMode::MicroPill,
    };

    match mode {
        OsdDisplayMode::Hidden => {}
        OsdDisplayMode::StatusDot => {
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_dot_{}",
                stream_ctx.hud_position.as_str()
            )))
            .anchor(anchor_align, anchor_offset)
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(99))
                    .stroke(Stroke::new(1.0, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::new(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                4.0,
                                c32(badge_rgb, text_alpha),
                            );
                            ui.label(
                                egui::RichText::new(format!("{:.0}", readout.fps))
                                    .monospace()
                                    .size(11.5)
                                    .strong()
                                    .color(c32(pal.text_primary, text_alpha)),
                            );
                        });
                    });
                if !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::MicroPill => {
            egui::Area::new(egui::Id::new(format!(
                "prism_micropill_{}",
                stream_ctx.hud_position.as_str()
            )))
            .anchor(anchor_align, anchor_offset)
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(16))
                    .stroke(Stroke::new(1.0, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                egui::RichText::new(format!("● {badge_label}"))
                                    .size(12.0)
                                    .strong()
                                    .color(c32(badge_rgb, text_alpha)),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1}ms · {:.0} FPS · {:.1} Mbps",
                                    readout.waterfall.network_rtt_ms,
                                    readout.fps,
                                    readout.bitrate_mbps,
                                ))
                                .monospace()
                                .size(12.0)
                                .color(c32(pal.text_primary, text_alpha)),
                            );
                            if stream_ctx.mic_transmitting {
                                ui.label(
                                    egui::RichText::new(if zh {
                                        "● 麦克风"
                                    } else {
                                        "● MIC"
                                    })
                                    .size(11.5)
                                    .strong()
                                    .color(c32(pal.status_lan, 255)),
                                );
                            }
                            if stream_ctx.camera_active {
                                ui.label(
                                    egui::RichText::new(if zh {
                                        "● 摄像头"
                                    } else {
                                        "● CAM"
                                    })
                                    .size(11.5)
                                    .strong()
                                    .color(Color32::from_rgb(239, 68, 68)),
                                );
                            }
                            if stream_ctx.view_only {
                                ui.label(
                                    egui::RichText::new(if zh { "仅观看" } else { "VIEW" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                            }
                            if !stream_ctx.mouse_captured {
                                // Crisp vector downward chevron — zero font glyph fallback risk
                                let (chev_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                let stroke = Stroke::new(1.5, c32(pal.text_secondary, 235));
                                let p = ui.painter();
                                let cx = chev_rect.center().x;
                                let cy = chev_rect.center().y;
                                p.line_segment(
                                    [Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)],
                                    stroke,
                                );
                                p.line_segment(
                                    [Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)],
                                    stroke,
                                );
                            }
                        });
                    });
                if !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::DetailedBar => {
            let wf = &readout.waterfall;
            let enc_total = wf.convert_ms + wf.encode_ms;
            let enc_tag = if wf.is_software_encoder { "SW" } else { "HW" };
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_detailed_{}",
                stream_ctx.hud_position.as_str()
            )))
            .anchor(anchor_align, anchor_offset)
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                egui::RichText::new(format!("● {badge_label}"))
                                    .size(11.5)
                                    .strong()
                                    .color(c32(badge_rgb, text_alpha)),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.0} FPS · {:.1} Mbps · E2E {:.1}ms",
                                    readout.fps,
                                    readout.bitrate_mbps,
                                    wf.estimated_e2e_ms(),
                                ))
                                .monospace()
                                .size(11.5)
                                .strong()
                                .color(c32(pal.text_primary, text_alpha)),
                            );
                            let stages_txt = if zh {
                                format!(
                                    "采{:.1} | {enc_tag}编{:.1} | 网{:.1} | 解{:.1} | 渲{:.1} ms · 丢包{:.1}%",
                                    wf.capture_ms,
                                    enc_total,
                                    wf.network_rtt_ms,
                                    wf.decode_ms,
                                    wf.render_ms,
                                    readout.packet_loss_percent
                                )
                            } else {
                                format!(
                                    "Cap {:.1} | {enc_tag} Enc {:.1} | Net {:.1} | Dec {:.1} | Rnd {:.1} ms · Loss {:.1}%",
                                    wf.capture_ms,
                                    enc_total,
                                    wf.network_rtt_ms,
                                    wf.decode_ms,
                                    wf.render_ms,
                                    readout.packet_loss_percent
                                )
                            };
                            ui.label(
                                egui::RichText::new(stages_txt)
                                    .monospace()
                                    .size(11.0)
                                    .color(c32(pal.text_secondary, text_alpha)),
                            );
                        });
                    });
                if !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::ExpandedControlCenter => {
            // Stack-allocated fixed buffer: ZERO hot-path heap allocations!
            let mut samples = [0.0f32; TelemetryHudModel::DEFAULT_HISTORY_LEN];
            let count = telemetry.copy_ordered_samples(&mut samples);

            egui::Area::new(egui::Id::new("prism_hud_drawer"))
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 14.0))
                .show(ctx, |ui| {
                    let drawer_alpha = pal.scaled_alpha(
                        stream_ctx.hud_opacity_percent.max(82),
                        false,
                    );
                    egui::Frame::new()
                        .fill(c32(pal.surface_bg, drawer_alpha))
                        .corner_radius(CornerRadius::same(12))
                        .stroke(Stroke::new(1.0, c32(pal.hairline, 255)))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 12],
                            blur: 28,
                            spread: 0,
                            color: Color32::from_black_alpha(120),
                        })
                        .inner_margin(egui::Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(528.0);

                            // Top Bar: Brand + 2-Tab Switcher (Quick Controls | Advanced Telemetry) + Collapse/Zen
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("◆ PrismLink")
                                        .size(13.5)
                                        .strong()
                                        .color(c32(pal.text_primary, 255)),
                                );
                                ui.add_space(6.0);

                                let quick_lbl = if zh { "快捷控制" } else { "Quick Controls" };
                                let tel_lbl = if zh { "高级遥测" } else { "Telemetry" };
                                if ui
                                    .selectable_label(
                                        *stream_ctx.drawer_tab == HudDrawerTab::QuickControls,
                                        egui::RichText::new(quick_lbl).size(12.5).strong(),
                                    )
                                    .clicked()
                                {
                                    *stream_ctx.drawer_tab = HudDrawerTab::QuickControls;
                                }
                                if ui
                                    .selectable_label(
                                        *stream_ctx.drawer_tab == HudDrawerTab::AdvancedTelemetry,
                                        egui::RichText::new(tel_lbl).size(12.5).strong(),
                                    )
                                    .clicked()
                                {
                                    *stream_ctx.drawer_tab = HudDrawerTab::AdvancedTelemetry;
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button(if zh { "收起" } else { "Collapse" })
                                            .clicked()
                                        {
                                            actions.push(UiAction::SetOsdMode(collapse_target));
                                        }
                                        if ui
                                            .small_button(if zh { "隐藏" } else { "Zen" })
                                            .clicked()
                                        {
                                            actions
                                                .push(UiAction::SetOsdMode(OsdDisplayMode::Hidden));
                                        }
                                    },
                                );
                            });

                            ui.add_space(4.0);
                            // Compact live link summary strip
                            ui.horizontal(|ui| {
                                let derp_tag = telemetry
                                    .derp_region
                                    .as_deref()
                                    .map(|r| format!(" ({r})"))
                                    .unwrap_or_default();
                                ui.label(
                                    egui::RichText::new(format!("● {badge_label}{derp_tag}"))
                                        .size(12.0)
                                        .strong()
                                        .color(c32(badge_rgb, 255)),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "E2E {:.1}ms · {:.0} FPS · {:.1} Mbps",
                                                readout.waterfall.estimated_e2e_ms(),
                                                readout.fps,
                                                readout.bitrate_mbps
                                            ))
                                            .monospace()
                                            .size(11.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                    },
                                );
                            });

                            if telemetry.link_kind == LinkProfileKind::TailscaleDerp {
                                ui.add_space(4.0);
                                egui::Frame::new()
                                    .fill(c32(pal.status_derp, 28))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "当前经由 Tailscale DERP 中继（1150B 应急档），已优先保障操控响应"
                                            } else {
                                                "Tailscale DERP relay active (1150B emergency mode) — prioritizing input responsiveness"
                                            })
                                            .size(11.5)
                                            .color(c32(pal.status_derp, 255)),
                                        );
                                    });
                            }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);

                            match *stream_ctx.drawer_tab {
                                HudDrawerTab::QuickControls => {
                                    // 1. Three Scene Presets
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "场景预设"
                                            } else {
                                                "Scene Preset"
                                            })
                                            .size(12.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        ui.add_space(4.0);
                                        for (preset, label_zh, label_en) in [
                                            (ScenePreset::FpsEsports, "FPS 竞技", "FPS Pro"),
                                            (
                                                ScenePreset::Studio444,
                                                "Sharp 办公",
                                                "Sharp Office",
                                            ),
                                            (
                                                ScenePreset::MobileEco,
                                                "移动省流",
                                                "Mobile Saver",
                                            ),
                                        ] {
                                            let selected = stream_ctx.active_preset == preset;
                                            let lbl = if zh { label_zh } else { label_en };
                                            if ui.selectable_label(selected, lbl).clicked()
                                                && !selected
                                            {
                                                actions.push(UiAction::SwitchPreset(preset));
                                            }
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 2. Voice Uplink (Mute / PTT / OpenMic) + AEC3 + Voice Typing
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "语音麦克风"
                                            } else {
                                                "Microphone"
                                            })
                                            .size(12.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        for (mode_opt, l_zh, l_en) in [
                                            (VoiceInputMode::Muted, "静音", "Muted"),
                                            (VoiceInputMode::PushToTalk, "按键", "PTT"),
                                            (VoiceInputMode::Vad, "语音激活", "VAD"),
                                            (VoiceInputMode::OpenMic, "自由麦", "Open"),
                                        ] {
                                            let sel = stream_ctx.voice_mode == mode_opt;
                                            let lbl = if zh { l_zh } else { l_en };
                                            if ui.selectable_label(sel, lbl).clicked() && !sel {
                                                actions.push(UiAction::SetVoiceMode(mode_opt));
                                            }
                                        }
                                        let mut aec = stream_ctx.aec_enabled;
                                        if prism_checkbox(ui, &mut aec, "AEC3", true, pal)
                                            .on_hover_text(format!(
                                                "Echo canceller: {} · Mic {:.0} dBFS",
                                                stream_ctx.aec_backend, stream_ctx.mic_rms_dbfs
                                            ))
                                            .changed()
                                        {
                                            actions.push(UiAction::SetAecEnabled(aec));
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 3. Clipboard Sync + Voice Typing Dictation Float
                                    ui.horizontal(|ui| {
                                        let mut cb_on = stream_ctx.clipboard_sync_enabled;
                                        if prism_checkbox(
                                            ui,
                                            &mut cb_on,
                                            if zh {
                                                "双向剪贴板"
                                            } else {
                                                "Clipboard Sync"
                                            },
                                            true,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::SetClipboardSync(cb_on));
                                        }
                                        ui.label(
                                            egui::RichText::new(stream_ctx.clipboard_status)
                                                .monospace()
                                                .size(11.0)
                                                .color(c32(pal.text_muted, 255)),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let vt_btn = egui::Button::new(
                                                    egui::RichText::new(if zh {
                                                        "语音听写 / UTF-8 注入"
                                                    } else {
                                                        "Voice Typing"
                                                    })
                                                    .size(12.0),
                                                )
                                                .selected(stream_ctx.voice_typing_open);
                                                if ui.add(vt_btn).clicked() {
                                                    actions.push(UiAction::ToggleVoiceTypingWindow);
                                                }
                                            },
                                        );
                                    });

                                    ui.add_space(6.0);
                                    // 4. Virtual Display 1-Click Switcher
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "虚拟显示器"
                                            } else {
                                                "Virtual Display"
                                            })
                                            .size(12.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        if ui.small_button("1080p120").clicked() {
                                            actions.push(UiAction::CreateVirtualDisplay {
                                                width: 1920,
                                                height: 1080,
                                                refresh_mhz: 120_000,
                                                hdr: false,
                                            });
                                        }
                                        if ui.small_button("1440p120").clicked() {
                                            actions.push(UiAction::CreateVirtualDisplay {
                                                width: 2560,
                                                height: 1440,
                                                refresh_mhz: 120_000,
                                                hdr: false,
                                            });
                                        }
                                        if ui.small_button("4K60").clicked() {
                                            actions.push(UiAction::CreateVirtualDisplay {
                                                width: 3840,
                                                height: 2160,
                                                refresh_mhz: 60_000,
                                                hdr: is_hdr10_active,
                                            });
                                        }
                                        if stream_ctx.active_virtual_display_id.is_some()
                                            && ui
                                                .small_button(if zh {
                                                    "恢复实体屏"
                                                } else {
                                                    "Restore"
                                                })
                                                .clicked()
                                        {
                                            actions.push(UiAction::DestroyVirtualDisplay);
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 5. Speaker Volume (0–200% Soft-Clip) & Host Speaker Mute
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "音量"
                                            } else {
                                                "Volume"
                                            })
                                            .size(12.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        let mut muted = stream_ctx.audio_muted;
                                        if prism_checkbox(
                                            ui,
                                            &mut muted,
                                            if zh { "静音" } else { "Mute" },
                                            true,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::SetAudioMuted(muted));
                                        }
                                        let mut vol_pct = (stream_ctx.audio_volume * 100.0).round();
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut vol_pct, 0.0..=200.0)
                                                    .suffix("%")
                                                    .step_by(5.0),
                                            )
                                            .changed()
                                        {
                                            actions.push(UiAction::SetAudioVolume(vol_pct / 100.0));
                                        }
                                        let mut host_mute = stream_ctx.host_speakers_muted;
                                        if prism_checkbox(
                                            ui,
                                            &mut host_mute,
                                            if zh {
                                                "被控端静音"
                                            } else {
                                                "Mute Host"
                                            },
                                            true,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::SetHostSpeakersMuted(host_mute));
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 6. Camera Uplink (Red Privacy LED) + View-Only + Special Keys
                                    ui.horizontal(|ui| {
                                        let mut cam_on = stream_ctx.camera_active;
                                        let cam_was_on = cam_on;
                                        let cam_lbl = if cam_was_on {
                                            if zh {
                                                format!("● 摄像头推流 ({}帧)", stream_ctx.camera_frames_sent)
                                            } else {
                                                format!("● Camera Live ({}f)", stream_ctx.camera_frames_sent)
                                            }
                                        } else if zh {
                                            "摄像头上行".to_owned()
                                        } else {
                                            "Camera Uplink".to_owned()
                                        };
                                        if prism_checkbox(
                                            ui,
                                            &mut cam_on,
                                            egui::RichText::new(cam_lbl).color(if cam_was_on {
                                                Color32::from_rgb(239, 68, 68)
                                            } else {
                                                c32(pal.text_primary, 255)
                                            }),
                                            true,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::ToggleCameraUplink(cam_on));
                                        }
                                        let mut vo = stream_ctx.view_only;
                                        if prism_checkbox(
                                            ui,
                                            &mut vo,
                                            if zh { "仅观看模式" } else { "View-Only" },
                                            true,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::ToggleViewOnly(vo));
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 6b. In-stream HUD Style, Position & Opacity Quick Switcher
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new("HUD")
                                                .size(12.0)
                                                .color(c32(pal.text_secondary, 255)),
                                        );
                                        for (m, l_zh, l_en) in [
                                            (OsdDisplayMode::StatusDot, "状态点", "Dot"),
                                            (OsdDisplayMode::MicroPill, "微胶囊", "Pill"),
                                            (OsdDisplayMode::DetailedBar, "详细条", "Bar"),
                                        ] {
                                            let sel = stream_ctx.compact_hud_mode == m;
                                            if ui
                                                .selectable_label(sel, if zh { l_zh } else { l_en })
                                                .clicked()
                                                && !sel
                                            {
                                                actions.push(UiAction::SetOsdMode(m));
                                            }
                                        }
                                        ui.separator();
                                        for (pos, l_zh, l_en) in [
                                            (HudPosition::TopCenter, "顶中", "TC"),
                                            (HudPosition::TopLeft, "顶左", "TL"),
                                            (HudPosition::TopRight, "顶右", "TR"),
                                            (HudPosition::BottomLeft, "底左", "BL"),
                                            (HudPosition::BottomRight, "底右", "BR"),
                                        ] {
                                            let sel = stream_ctx.hud_position == pos;
                                            if ui
                                                .selectable_label(sel, if zh { l_zh } else { l_en })
                                                .clicked()
                                                && !sel
                                            {
                                                actions.push(UiAction::SetHudPosition(pos));
                                            }
                                        }
                                        ui.separator();
                                        let mut opacity =
                                            stream_ctx.hud_opacity_percent.clamp(30, 100);
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut opacity, 30..=100)
                                                    .suffix("%")
                                                    .show_value(true),
                                            )
                                            .on_hover_text(if zh {
                                                "浮窗不透明度"
                                            } else {
                                                "HUD opacity"
                                            })
                                            .changed()
                                        {
                                            actions.push(UiAction::SetHudOpacity(opacity));
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "特殊按键"
                                            } else {
                                                "Special Keys"
                                            })
                                            .size(12.0)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        for (lbl, act) in [
                                            ("Ctrl+Alt+Del", SpecialKeyAction::CtrlAltDel),
                                            ("Alt+F4", SpecialKeyAction::AltF4),
                                            ("Win", SpecialKeyAction::WinSuper),
                                            ("Esc", SpecialKeyAction::Esc),
                                        ] {
                                            if ui.small_button(lbl).clicked() {
                                                actions.push(UiAction::SendSpecialKey(act));
                                            }
                                        }
                                    });

                                    ui.add_space(6.0);
                                    // 7. Quick File Send & Live Bidirectional Transfer Queue
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "文件传输"
                                            } else {
                                                "File Transfer"
                                            })
                                            .size(12.0)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(stream_ctx.file_path_input)
                                                .desired_width(290.0)
                                                .hint_text(if zh {
                                                    "/路径/文件"
                                                } else {
                                                    "/path/to/file"
                                                }),
                                        );
                                        if ui
                                            .small_button(if zh { "发送" } else { "Send" })
                                            .clicked()
                                            && !stream_ctx.file_path_input.trim().is_empty()
                                        {
                                            actions.push(UiAction::SendFilePath(
                                                stream_ctx.file_path_input.trim().to_owned(),
                                            ));
                                        }
                                    });
                                    for ft in stream_ctx.active_file_transfers.iter().take(3) {
                                        ui.horizontal(|ui| {
                                            let pct = if ft.total_bytes > 0 {
                                                (ft.transferred_bytes as f32
                                                    / ft.total_bytes as f32)
                                                    .clamp(0.0, 1.0)
                                            } else {
                                                1.0
                                            };
                                            let col = if ft.failed {
                                                Color32::from_rgb(239, 68, 68)
                                            } else if ft.completed {
                                                c32(pal.status_lan, 255)
                                            } else {
                                                c32(pal.accent, 255)
                                            };
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{} {} · {:.0}% · {}",
                                                    if ft.direction == "upload" { "↑" } else { "↓" },
                                                    ft.filename,
                                                    pct * 100.0,
                                                    ft.status
                                                ))
                                                .monospace()
                                                .size(10.5)
                                                .color(col),
                                            );
                                            if !ft.completed
                                                && !ft.failed
                                                && ui
                                                    .small_button(if zh { "取消" } else { "Cancel" })
                                                    .clicked()
                                            {
                                                actions.push(UiAction::CancelFileTransfer(
                                                    ft.transfer_id,
                                                ));
                                            }
                                        });
                                    }

                                    ui.add_space(6.0);
                                    // 8. Remote Power (2-Step Confirmation Guard)
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "远程电源"
                                            } else {
                                                "Remote Power"
                                            })
                                            .size(12.0)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        for (l_zh, l_en, act) in [
                                            ("锁屏", "Lock", RemotePowerAction::Lock),
                                            ("休眠", "Sleep", RemotePowerAction::Sleep),
                                            ("重启", "Restart", RemotePowerAction::Restart),
                                            ("关机", "Shutdown", RemotePowerAction::Shutdown),
                                        ] {
                                            if ui.small_button(if zh { l_zh } else { l_en }).clicked()
                                            {
                                                *stream_ctx.pending_power_confirm = Some(act);
                                            }
                                        }
                                        if let Some(st) = stream_ctx.power_status {
                                            ui.label(
                                                egui::RichText::new(st)
                                                    .size(10.5)
                                                    .color(c32(pal.text_muted, 255)),
                                            );
                                        }
                                    });
                                    if let Some(pending_act) = *stream_ctx.pending_power_confirm {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(if zh {
                                                    format!("确认对远端执行 {:?}？", pending_act)
                                                } else {
                                                    format!("Confirm remote {:?}?", pending_act)
                                                })
                                                .size(11.5)
                                                .strong()
                                                .color(Color32::from_rgb(239, 68, 68)),
                                            );
                                            if ui
                                                .small_button(if zh { "确认执行" } else { "Confirm" })
                                                .clicked()
                                            {
                                                actions.push(UiAction::SendRemotePower {
                                                    action: pending_act,
                                                    dry_run: false,
                                                });
                                                *stream_ctx.pending_power_confirm = None;
                                            }
                                            if ui
                                                .small_button(if zh { "取消" } else { "Cancel" })
                                                .clicked()
                                            {
                                                *stream_ctx.pending_power_confirm = None;
                                            }
                                        });
                                    }
                                }
                                HudDrawerTab::AdvancedTelemetry => {
                                    // Render path & decoder badge
                                    let is_zero_copy =
                                        stream_ctx.render_path_label.starts_with("Zero-Copy");
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · MTU {}B",
                                                stream_ctx.render_path_label,
                                                telemetry.max_udp_payload_bytes
                                            ))
                                            .monospace()
                                            .size(11.5)
                                            .color(if is_zero_copy {
                                                c32(pal.status_lan, 255)
                                            } else {
                                                c32(pal.accent, 255)
                                            }),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "Dec: {}",
                                                        stream_ctx.decoder_backend
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(c32(pal.text_muted, 255)),
                                                );
                                            },
                                        );
                                    });

                                    ui.add_space(4.0);
                                    // 5-Stage Latency Waterfall (Capture | Convert+Encode | Network | Decode | Render)
                                    let wf = &readout.waterfall;
                                    let enc_total = wf.convert_ms + wf.encode_ms;
                                    let enc_mode = if wf.is_software_encoder { "SW" } else { "HW" };
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Cap {:.1} | {enc_mode} Enc {:.1} (Conv {:.1}) | Net {:.1} | Dec {:.1} | Rnd {:.1} ms",
                                            wf.capture_ms,
                                            enc_total,
                                            wf.convert_ms,
                                            wf.network_rtt_ms,
                                            wf.decode_ms,
                                            wf.render_ms
                                        ))
                                        .monospace()
                                        .size(10.8)
                                        .color(c32(pal.text_secondary, 255)),
                                    );

                                    let frame_budget_ms =
                                        1000.0 / stream_ctx.active_video.fps.max(15) as f32;
                                    if wf.is_software_encoder && enc_total > frame_budget_ms * 0.70 {
                                        ui.add_space(2.0);
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "⚠ 被控端正在 CPU 软编且编码耗时较高，建议 720p–1080p @ 60fps 以降低延迟"
                                            } else {
                                                "⚠ Host CPU software encoder is near frame budget — recommend 720p–1080p @ 60fps"
                                            })
                                            .size(11.0)
                                            .color(c32(pal.status_derp, 255)),
                                        );
                                    }

                                    let (bar_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(512.0, 7.0),
                                        egui::Sense::hover(),
                                    );
                                    let bar_painter = ui.painter_at(bar_rect);
                                    bar_painter.rect_filled(
                                        bar_rect,
                                        CornerRadius::same(4),
                                        c32(pal.canvas_bg, 220),
                                    );
                                    let total_ms = (wf.capture_ms
                                        + enc_total
                                        + wf.network_rtt_ms * 0.5
                                        + wf.decode_ms
                                        + wf.render_ms)
                                        .max(1.0);
                                    let segments = [
                                        (wf.capture_ms, c32(pal.status_p2p, 240)),
                                        (enc_total, c32(pal.accent, 245)),
                                        (wf.network_rtt_ms * 0.5, c32(pal.status_lan, 240)),
                                        (wf.decode_ms, c32(pal.status_derp, 240)),
                                        (wf.render_ms, c32(pal.status_danger, 220)),
                                    ];
                                    let mut x_cursor = bar_rect.left();
                                    for (ms, color) in segments {
                                        let seg_w = (ms / total_ms) * bar_rect.width();
                                        if seg_w >= 1.0 {
                                            bar_painter.rect_filled(
                                                Rect::from_min_max(
                                                    Pos2::new(x_cursor, bar_rect.top()),
                                                    Pos2::new(
                                                        (x_cursor + seg_w).min(bar_rect.right()),
                                                        bar_rect.bottom(),
                                                    ),
                                                ),
                                                CornerRadius::same(3),
                                                color,
                                            );
                                            x_cursor += seg_w;
                                        }
                                    }

                                    // 120-frame frametime sparkline
                                    ui.add_space(4.0);
                                    let (rect, _) = ui.allocate_exact_size(
                                        Vec2::new(496.0, 56.0),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(
                                        rect,
                                        CornerRadius::same(6),
                                        c32(pal.canvas_bg, 220),
                                    );
                                    let max_ms = 24.0f32;
                                    let y_120 = rect.bottom() - (8.33 / max_ms) * rect.height();
                                    let y_60 = rect.bottom() - (16.67 / max_ms) * rect.height();
                                    painter.line_segment(
                                        [
                                            Pos2::new(rect.left(), y_120),
                                            Pos2::new(rect.right(), y_120),
                                        ],
                                        Stroke::new(1.0, c32(pal.status_lan, 65)),
                                    );
                                    painter.line_segment(
                                        [
                                            Pos2::new(rect.left(), y_60),
                                            Pos2::new(rect.right(), y_60),
                                        ],
                                        Stroke::new(1.0, c32(pal.status_derp, 65)),
                                    );
                                    if count >= 2 {
                                        let step_x = rect.width()
                                            / (TelemetryHudModel::DEFAULT_HISTORY_LEN as f32);
                                        for i in 1..count {
                                            let x0 = rect.left() + ((i - 1) as f32) * step_x;
                                            let x1 = rect.left() + (i as f32) * step_x;
                                            let y0 = rect.bottom()
                                                - (samples[i - 1].clamp(0.0, max_ms) / max_ms)
                                                    * rect.height();
                                            let y1 = rect.bottom()
                                                - (samples[i].clamp(0.0, max_ms) / max_ms)
                                                    * rect.height();
                                            painter.line_segment(
                                                [Pos2::new(x0, y0), Pos2::new(x1, y1)],
                                                Stroke::new(1.6, c32(pal.accent, 240)),
                                            );
                                        }
                                    }

                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Video FEC: {} · Audio FEC: {} · Loss: {:.2}%",
                                            readout.fec_recovered_shards,
                                            readout.audio_fec_recovered,
                                            readout.packet_loss_percent
                                        ))
                                        .font(FontId::new(10.5, FontFamily::Monospace))
                                        .color(c32(pal.text_muted, 255)),
                                    );

                                    ui.add_space(6.0);
                                    // Advanced Codec, HDR10, 4:4:4, and Multi-Channel Audio Overrides
                                    ui.horizontal(|ui| {
                                        ui.label(if zh { "编码:" } else { "Codec:" });
                                        for (codec, label) in [
                                            (VideoCodec::Hevc, "HEVC"),
                                            (VideoCodec::H264, "H264"),
                                            (VideoCodec::Av1, "AV1"),
                                        ] {
                                            let supported = stream_ctx
                                                .negotiated_codecs
                                                .iter()
                                                .any(|vc| codec_from_proto_i32(vc.codec) == codec);
                                            let selected = active_codec == codec;
                                            if ui
                                                .add_enabled(
                                                    supported,
                                                    egui::Button::selectable(selected, label),
                                                )
                                                .clicked()
                                                && !selected
                                            {
                                                actions.push(UiAction::SwitchCodec(codec));
                                            }
                                        }
                                        ui.separator();
                                        ui.label(if zh { "声道:" } else { "Audio:" });
                                        for layout in [
                                            AudioChannelLayout::Stereo20,
                                            AudioChannelLayout::Surround51,
                                            AudioChannelLayout::Surround71,
                                        ] {
                                            let selected =
                                                stream_ctx.active_audio_layout == layout;
                                            if ui
                                                .selectable_label(
                                                    selected,
                                                    audio_layout_short(layout),
                                                )
                                                .clicked()
                                                && !selected
                                            {
                                                actions.push(UiAction::SwitchAudioLayout(layout));
                                            }
                                        }
                                    });

                                    ui.add_space(4.0);
                                    // Dynamic live bitrate override slider (1–150 Mbps)
                                    ui.horizontal(|ui| {
                                        ui.label(if zh { "码率:" } else { "Bitrate:" });
                                        let mut mbps = (stream_ctx.active_video.target_bitrate_kbps
                                            as f32
                                            / 1000.0)
                                            .clamp(1.0, 150.0);
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut mbps, 1.0..=150.0)
                                                    .suffix(" Mbps")
                                                    .step_by(1.0),
                                            )
                                            .changed()
                                        {
                                            actions.push(UiAction::SetBitrateKbps(
                                                (mbps * 1000.0).round() as u32,
                                            ));
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        let mut hdr = is_hdr10_active;
                                        if prism_checkbox(
                                            ui,
                                            &mut hdr,
                                            "HDR",
                                            supports_hdr10,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::ToggleHdr10(hdr));
                                        }
                                        let mut yuv444 = is_444_active;
                                        let label_444 = if supports_hw_444 {
                                            "YUV 4:4:4"
                                        } else if supports_sw_444 {
                                            "SW 4:4:4"
                                        } else {
                                            "4:4:4 N/A"
                                        };
                                        if prism_checkbox(
                                            ui,
                                            &mut yuv444,
                                            label_444,
                                            supports_hw_444 || supports_sw_444,
                                            pal,
                                        )
                                        .changed()
                                        {
                                            actions.push(UiAction::ToggleYuv444(yuv444));
                                        }
                                    });

                                    // Gamepads & Host Diagnostics
                                    if !stream_ctx.gamepads.is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.label(if zh { "手柄:" } else { "Gamepads:" });
                                            for gp in stream_ctx.gamepads {
                                                let imu_tag = if gp.has_imu { " +IMU" } else { "" };
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "P{}:{:?}{}",
                                                        gp.slot + 1,
                                                        gp.kind,
                                                        imu_tag
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(c32(pal.status_lan, 255)),
                                                )
                                                .on_hover_text(&gp.name);
                                                if ui
                                                    .small_button(if zh {
                                                        "测试震动"
                                                    } else {
                                                        "Rumble"
                                                    })
                                                    .clicked()
                                                {
                                                    actions
                                                        .push(UiAction::TestGamepadRumble(gp.slot));
                                                }
                                            }
                                        });
                                    }

                                    if !stream_ctx.host_health_checks.is_empty() {
                                        ui.add_space(4.0);
                                        let toggle_txt = if *stream_ctx.show_health_drawer {
                                            format!(
                                                "▼ {} ({})",
                                                if zh {
                                                    "被控端环境体检"
                                                } else {
                                                    "Host Diagnostics"
                                                },
                                                stream_ctx.host_health_checks.len()
                                            )
                                        } else {
                                            format!(
                                                "▶ {} ({})",
                                                if zh {
                                                    "被控端环境体检"
                                                } else {
                                                    "Host Diagnostics"
                                                },
                                                stream_ctx.host_health_checks.len()
                                            )
                                        };
                                        if ui
                                            .selectable_label(
                                                *stream_ctx.show_health_drawer,
                                                toggle_txt,
                                            )
                                            .clicked()
                                        {
                                            *stream_ctx.show_health_drawer =
                                                !*stream_ctx.show_health_drawer;
                                        }
                                        if *stream_ctx.show_health_drawer {
                                            egui::Frame::new()
                                                .fill(c32(pal.canvas_bg, 210))
                                                .corner_radius(CornerRadius::same(6))
                                                .inner_margin(egui::Margin::same(8))
                                                .show(ui, |ui| {
                                                    for item in stream_ctx.host_health_checks {
                                                        let (sym, col) = if item.ok {
                                                            ("✓", c32(pal.status_lan, 255))
                                                        } else {
                                                            ("!", c32(pal.status_derp, 255))
                                                        };
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{sym} {}: {}",
                                                                item.component, item.detail
                                                            ))
                                                            .monospace()
                                                            .size(10.5)
                                                            .color(col),
                                                        );
                                                    }
                                                });
                                        }
                                    }
                                }
                            }

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);

                            // Footer Quick Actions
                            ui.horizontal(|ui| {
                                if ui
                                    .button(if zh {
                                        "锁定鼠标 (Z)"
                                    } else {
                                        "Resume Mouse (Z)"
                                    })
                                    .clicked()
                                {
                                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::MicroPill));
                                    actions.push(UiAction::ToggleMouseCapture);
                                }
                                if ui
                                    .button(if zh {
                                        "刷新画面"
                                    } else {
                                        "Force IDR"
                                    })
                                    .clicked()
                                {
                                    actions.push(UiAction::RequestIdr);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button(
                                                egui::RichText::new(if zh {
                                                    "安全断开"
                                                } else {
                                                    "Disconnect"
                                                })
                                                .strong()
                                                .color(c32(pal.status_danger, 255)),
                                            )
                                            .clicked()
                                        {
                                            actions.push(UiAction::Disconnect);
                                        }
                                    },
                                );
                            });

                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(if zh {
                                    "快捷键：Ctrl+Alt+Shift+P 展开面板 · +V 语音听写 · +Z 锁定鼠标 · +Q 断开"
                                } else {
                                    "Hotkeys: Ctrl+Alt+Shift+P HUD · +V Voice Type · +Z Mouse Lock · +Q Disconnect"
                                })
                                .size(10.5)
                                .color(c32(pal.text_muted, 255)),
                            );
                        });
                });
        }
    }

    actions
}

/// Floating driverless Voice Typing & UTF-8 text injection panel (`Ctrl+Alt+Shift+V`).
pub fn draw_voice_typing_window(
    ctx: &egui::Context,
    state: &mut VoiceTypingState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();

    egui::Area::new(egui::Id::new("prism_voice_typing_float"))
        .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -32.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 246))
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0, c32(pal.accent, 190)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(115),
                })
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(450.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "◆ 语音听写与 UTF-8 焦点注入"
                            } else {
                                "◆ Voice Typing & UTF-8 Focus Inject"
                            })
                            .size(13.5)
                            .strong()
                            .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(if zh { "关闭" } else { "Close" }).clicked() {
                                actions.push(UiAction::ToggleVoiceTypingWindow);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if zh {
                            "免虚拟声卡驱动，直接将中文/UTF-8 文本或本地 ASR 听写结果注入被控端当前光标。"
                        } else {
                            "Inject UTF-8 text or local ASR dictation directly into the Host's active cursor (driverless)."
                        })
                        .size(11.5)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    ui.add_space(8.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.text_input)
                            .desired_width(436.0)
                            .hint_text(if zh {
                                "输入中文或英文文本，按 Enter 立即注入被控端…"
                            } else {
                                "Type UTF-8 text and press Enter to inject…"
                            }),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let send_now = ui
                            .button(if zh { "立即注入焦点" } else { "Inject to Host" })
                            .clicked()
                            || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if send_now && !state.text_input.trim().is_empty() {
                            let payload = std::mem::take(&mut state.text_input);
                            actions.push(UiAction::SendAsrText(payload));
                        }
                        let rec_label = if state.recording {
                            if zh {
                                "● 停止并本地识别"
                            } else {
                                "● Stop & Transcribe"
                            }
                        } else if zh {
                            "开始本地语音听写"
                        } else {
                            "Record Local ASR"
                        };
                        if ui
                            .add_enabled(state.asr_available, egui::Button::new(rec_label))
                            .on_disabled_hover_text(
                                "Set PRISMLINK_ASR_CMD (e.g. 'whisper-cli -m model.bin -f {wav} --no-timestamps') to enable local mic ASR.",
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ToggleAsrMicRecord);
                        }
                    });
                    if let Some(status) = &state.status {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(status)
                                .monospace()
                                .size(11.0)
                                .color(c32(pal.accent, 255)),
                        );
                    }
                });
        });

    actions
}
