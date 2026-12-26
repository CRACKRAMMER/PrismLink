use std::time::Instant;

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use prismlink_client_core::{
    ClientControlRole, MouseMode, TelemetryHudModel, ThrottledNumericReadout,
};
use prismlink_protocol::{LinkProfileKind, proto::SpecialKeyAction};

use crate::theme::{HudDrawerTab, HudPalette, HudPosition, OsdDisplayMode};

use super::osd_drawer_controls::draw_quick_controls_tab;
use super::osd_drawer_telemetry::draw_advanced_telemetry_tab;
use super::painters::{
    AndroidNavGlyph, android_nav_vector_button, c32, paint_prism_mark, paint_status_dot,
};
use super::state::{InStreamUiContext, UiAction};

fn compact_area_anchor(screen: Rect, pos: HudPosition) -> (egui::Align2, Pos2) {
    let pad_x = 14.0;
    let pad_y = 12.0;
    match pos {
        HudPosition::TopCenter => (
            egui::Align2::CENTER_TOP,
            Pos2::new(screen.center().x, screen.top() + pad_y),
        ),
        HudPosition::TopLeft => (
            egui::Align2::LEFT_TOP,
            Pos2::new(screen.left() + pad_x, screen.top() + pad_y),
        ),
        HudPosition::TopRight => (
            egui::Align2::RIGHT_TOP,
            Pos2::new(screen.right() - pad_x, screen.top() + pad_y),
        ),
        HudPosition::BottomLeft => (
            egui::Align2::LEFT_BOTTOM,
            Pos2::new(screen.left() + pad_x, screen.bottom() - pad_y),
        ),
        HudPosition::BottomRight => (
            egui::Align2::RIGHT_BOTTOM,
            Pos2::new(screen.right() - pad_x, screen.bottom() - pad_y),
        ),
    }
}

/// Draw the in-stream Magnetic MicroPill OR Expanded Precision Telemetry Control Center 2.0.
///
/// NOTE: Caller MUST NOT call this function at all when `mode == OsdDisplayMode::Hidden`
/// (guarantees zero egui CPU/GPU pass overhead in Zen gaming mode).
pub fn draw_in_stream_osd(
    ctx: &egui::Context,
    mode: OsdDisplayMode,
    telemetry: &mut TelemetryHudModel,
    mut stream_ctx: InStreamUiContext<'_>,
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
        (LinkProfileKind::RelayP2p, true) => "穿透直连",
        (LinkProfileKind::TailscaleDerp, true) => "DERP 中继",
        (LinkProfileKind::RelayTunnel, true) => "加密中继",
        (k, false) => HudPalette::link_badge_label(k),
    };

    let screen_rect = ctx.content_rect();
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

    let is_android_host =
        stream_ctx.host_platform == prismlink_protocol::proto::PlatformOs::Android;

    // Floating compact Android Navigation & Casting Pill at bottom-center when controlling an Android Host
    if is_android_host
        && mode != OsdDisplayMode::ExpandedControlCenter
        && !stream_ctx.view_only
        && !stream_ctx.host_session_permissions.view_only
    {
        let bottom_hud_active = mode != OsdDisplayMode::Hidden
            && matches!(
                stream_ctx.hud_position,
                HudPosition::BottomLeft | HudPosition::BottomRight
            );
        let nav_y_offset = if bottom_hud_active { -54.0 } else { -14.0 };
        egui::Area::new(egui::Id::new("prism_android_nav_bar"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, nav_y_offset))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha.max(210)))
                    .corner_radius(CornerRadius::same(99))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 220)))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let can_act = stream_ctx.host_session_permissions.allow_keyboard_mouse
                                && stream_ctx.control_state.your_role
                                    != prismlink_client_core::ClientControlRole::Observer;
                            for (glyph, tip_zh, tip_en, act) in [
                                (
                                    AndroidNavGlyph::Back,
                                    "返回",
                                    "Back",
                                    SpecialKeyAction::AndroidBack,
                                ),
                                (
                                    AndroidNavGlyph::Home,
                                    "主页",
                                    "Home",
                                    SpecialKeyAction::AndroidHome,
                                ),
                                (
                                    AndroidNavGlyph::Recents,
                                    "多任务",
                                    "Recents",
                                    SpecialKeyAction::AndroidRecents,
                                ),
                                (
                                    AndroidNavGlyph::Notifications,
                                    "通知栏",
                                    "Notifications",
                                    SpecialKeyAction::AndroidNotifications,
                                ),
                            ] {
                                if android_nav_vector_button(
                                    ui,
                                    can_act,
                                    glyph,
                                    None,
                                    if zh { tip_zh } else { tip_en },
                                    pal,
                                ) {
                                    actions.push(UiAction::SendSpecialKey(act));
                                }
                            }
                            for (lbl, tip_zh, tip_en, act) in [
                                ("Vol-", "音量-", "Vol-", SpecialKeyAction::AndroidVolumeDown),
                                ("Vol+", "音量+", "Vol+", SpecialKeyAction::AndroidVolumeUp),
                            ] {
                                if ui
                                    .add_enabled(can_act, egui::Button::new(lbl).small())
                                    .on_hover_text(if zh { tip_zh } else { tip_en })
                                    .clicked()
                                {
                                    actions.push(UiAction::SendSpecialKey(act));
                                }
                            }
                            if android_nav_vector_button(
                                ui,
                                can_act,
                                AndroidNavGlyph::Power,
                                None,
                                if zh { "电源键" } else { "Power" },
                                pal,
                            ) {
                                actions
                                    .push(UiAction::SendSpecialKey(SpecialKeyAction::AndroidPower));
                            }
                            if ui
                                .add_enabled(
                                    can_act,
                                    egui::Button::new(if zh { "熄屏" } else { "Screen" }).small(),
                                )
                                .on_hover_text(if zh {
                                    "切换手机实体屏开关"
                                } else {
                                    "Toggle phone physical screen"
                                })
                                .clicked()
                            {
                                actions.push(UiAction::SendSpecialKey(
                                    SpecialKeyAction::AndroidToggleScreenOff,
                                ));
                            }
                            ui.separator();
                            let rot_suffix = match stream_ctx.video_rotation_quarter_turns & 3 {
                                1 => Some("90°"),
                                2 => Some("180°"),
                                3 => Some("270°"),
                                _ => None,
                            };
                            if android_nav_vector_button(
                                ui,
                                true,
                                AndroidNavGlyph::Rotate,
                                rot_suffix,
                                if zh {
                                    "顺时针旋转画面 90°"
                                } else {
                                    "Rotate video 90° CW"
                                },
                                pal,
                            ) {
                                actions.push(UiAction::RotateVideoCw);
                            }
                            if ui
                                .small_button(if zh { "适配" } else { "Fit" })
                                .on_hover_text(if zh {
                                    "按画面比例调整窗口大小"
                                } else {
                                    "Fit window to stream aspect"
                                })
                                .clicked()
                            {
                                actions.push(UiAction::FitWindowToVideoAspect);
                            }
                        });
                    });
            });
    }

    // Always surface incoming Host file confirmation prompts regardless of HUD expansion state
    if !stream_ctx.pending_file_offers.is_empty() {
        egui::Area::new(egui::Id::new("prism_incoming_file_prompt"))
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 56.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(c32(pal.surface_bg, 240))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, c32(pal.accent, 220)))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        for offer in stream_ctx.pending_file_offers.iter().take(3) {
                            let size_kb = (offer.total_bytes as f64 / 1024.0).max(0.1);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!(
                                            "远端请求发送文件: {} ({size_kb:.1} KB)",
                                            offer.filename
                                        )
                                    } else {
                                        format!(
                                            "Incoming file from Host: {} ({size_kb:.1} KB)",
                                            offer.filename
                                        )
                                    })
                                    .size(12.0)
                                    .strong()
                                    .color(c32(pal.text_primary, 255)),
                                );
                                if ui
                                    .small_button(if zh { "接受保存" } else { "Accept" })
                                    .clicked()
                                {
                                    actions.push(UiAction::RespondIncomingFileOffer {
                                        transfer_id: offer.transfer_id,
                                        accept: true,
                                    });
                                }
                                if ui
                                    .small_button(if zh { "拒绝" } else { "Decline" })
                                    .clicked()
                                {
                                    actions.push(UiAction::RespondIncomingFileOffer {
                                        transfer_id: offer.transfer_id,
                                        accept: false,
                                    });
                                }
                            });
                        }
                    });
            });
    }

    match mode {
        OsdDisplayMode::Hidden => {}
        OsdDisplayMode::StatusDot => {
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_dot_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(68.0, 28.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(99))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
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
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_micropill_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(320.0, 32.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let mut pill_action_clicked = false;
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(16))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            paint_status_dot(ui, c32(badge_rgb, text_alpha), false);
                            ui.label(
                                egui::RichText::new(badge_label)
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
                                paint_status_dot(ui, c32(pal.status_lan, 255), false);
                                ui.label(
                                    egui::RichText::new(if zh { "麦克风" } else { "MIC" })
                                        .size(11.5)
                                        .strong()
                                        .color(c32(pal.status_lan, 255)),
                                );
                            }
                            if stream_ctx.camera_active {
                                paint_status_dot(ui, c32(pal.status_danger, 255), false);
                                ui.label(
                                    egui::RichText::new(if zh { "摄像头" } else { "CAM" })
                                        .size(11.5)
                                        .strong()
                                        .color(c32(pal.status_danger, 255)),
                                );
                            }
                            if stream_ctx.control_state.your_role == ClientControlRole::Observer {
                                ui.label(
                                    egui::RichText::new(if zh { "观看中" } else { "OBSERVER" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                                if stream_ctx.control_state.handoff_available
                                    && !stream_ctx.mouse_captured
                                {
                                    let req_lbl =
                                        if stream_ctx.control_state.controller_session_id == 0 {
                                            if zh { "接管控制" } else { "Take Control" }
                                        } else if zh {
                                            "请求控制"
                                        } else {
                                            "Request"
                                        };
                                    if ui
                                        .small_button(
                                            egui::RichText::new(req_lbl)
                                                .size(10.5)
                                                .strong()
                                                .color(c32(pal.accent, 255)),
                                        )
                                        .clicked()
                                    {
                                        pill_action_clicked = true;
                                        actions.push(UiAction::RequestControlHandoff);
                                    }
                                }
                            } else if stream_ctx.control_state.observer_count > 0 {
                                let n = stream_ctx.control_state.observer_count;
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!("控端 (+{n})")
                                    } else {
                                        format!("CTRL (+{n})")
                                    })
                                    .size(11.0)
                                    .strong()
                                    .color(c32(pal.accent, 255)),
                                );
                            } else if stream_ctx.view_only {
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
                                let stroke = Stroke::new(1.5_f32, c32(pal.text_secondary, 235));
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
                if !pill_action_clicked
                    && !stream_ctx.mouse_captured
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
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_detailed_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(560.0, 34.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let mut bar_action_clicked = false;
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            paint_status_dot(ui, c32(badge_rgb, text_alpha), false);
                            ui.label(
                                egui::RichText::new(badge_label)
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
                            if stream_ctx.control_state.your_role == ClientControlRole::Observer {
                                ui.label(
                                    egui::RichText::new(if zh { "观看中" } else { "OBSERVER" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                                if stream_ctx.control_state.handoff_available
                                    && !stream_ctx.mouse_captured
                                    && ui
                                        .small_button(
                                            egui::RichText::new(if zh {
                                                "请求控制"
                                            } else {
                                                "Request"
                                            })
                                            .size(10.5)
                                            .strong()
                                            .color(c32(pal.accent, 255)),
                                        )
                                        .clicked()
                                {
                                    bar_action_clicked = true;
                                    actions.push(UiAction::RequestControlHandoff);
                                }
                            } else if stream_ctx.control_state.observer_count > 0 {
                                let n = stream_ctx.control_state.observer_count;
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!("控端 (+{n})")
                                    } else {
                                        format!("CTRL (+{n})")
                                    })
                                    .size(11.0)
                                    .strong()
                                    .color(c32(pal.accent, 255)),
                                );
                            }
                        });
                    });
                if !bar_action_clicked
                    && !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::ExpandedControlCenter => {
            let drawer_w = (screen_rect.width() - 28.0).clamp(320.0, 596.0);

            egui::Area::new(egui::Id::new("prism_hud_drawer"))
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 10.0))
                .default_size(Vec2::new(
                    drawer_w + 32.0,
                    (screen_rect.height() - 20.0).max(320.0),
                ))
                .show(ctx, |ui| {
                    let drawer_alpha =
                        pal.scaled_alpha(stream_ctx.hud_opacity_percent.max(82), false);
                    egui::Frame::new()
                        .fill(c32(pal.surface_bg, drawer_alpha))
                        .corner_radius(CornerRadius::same(12))
                        .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255)))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 12],
                            blur: 28,
                            spread: 0,
                            color: Color32::from_black_alpha(120),
                        })
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_width(drawer_w);

                            // Top Bar: Brand + 2-Tab Switcher (Quick Controls | Advanced Telemetry) + Collapse/Zen
                            ui.horizontal(|ui| {
                                paint_prism_mark(
                                    ui,
                                    14.0,
                                    c32(pal.accent, 255),
                                    c32(pal.status_p2p, 235),
                                );
                                ui.label(
                                    egui::RichText::new("PrismLink")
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
                                paint_status_dot(ui, c32(badge_rgb, 255), false);
                                ui.label(
                                    egui::RichText::new(format!("{badge_label}{derp_tag}"))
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

                            // Multi-Client Authoritative Control Role Banner
                            let cs = stream_ctx.control_state;
                            if cs.your_role == ClientControlRole::Observer || cs.observer_count > 0
                            {
                                ui.add_space(4.0);
                                let banner_col = if cs.your_role == ClientControlRole::Observer {
                                    pal.status_derp
                                } else {
                                    pal.accent
                                };
                                egui::Frame::new()
                                    .fill(c32(banner_col, 24))
                                    .corner_radius(CornerRadius::same(8))
                                    .stroke(Stroke::new(1.0_f32, c32(banner_col, 95)))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if cs.your_role == ClientControlRole::Observer {
                                                let ctrl_desc = if cs.controller_session_id == 0 {
                                                    if zh {
                                                        "当前无主控端 · 仅观看模式".to_owned()
                                                    } else {
                                                        "Control vacant · Observing".to_owned()
                                                    }
                                                } else {
                                                    let cname = if cs.controller_name.trim().is_empty()
                                                    {
                                                        if zh {
                                                            "其他客户端"
                                                        } else {
                                                            "another client"
                                                        }
                                                    } else {
                                                        cs.controller_name.as_str()
                                                    };
                                                    if zh {
                                                        format!("观看模式 · 当前由「{cname}」控制")
                                                    } else {
                                                        format!(
                                                            "Observing · Controlled by {cname}"
                                                        )
                                                    }
                                                };
                                                ui.label(
                                                    egui::RichText::new(ctrl_desc)
                                                        .size(11.5)
                                                        .strong()
                                                        .color(c32(pal.text_primary, 255)),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if cs.handoff_available {
                                                            let btn_lbl =
                                                                if cs.controller_session_id == 0 {
                                                                    if zh {
                                                                        "立即接管控制"
                                                                    } else {
                                                                        "Take Control"
                                                                    }
                                                                } else if zh {
                                                                    "请求接管控制"
                                                                } else {
                                                                    "Request Control"
                                                                };
                                                            if ui
                                                                .small_button(
                                                                    egui::RichText::new(btn_lbl)
                                                                        .strong()
                                                                        .color(c32(
                                                                            pal.accent, 255,
                                                                        )),
                                                                )
                                                                .clicked()
                                                            {
                                                                actions.push(
                                                                    UiAction::RequestControlHandoff,
                                                                );
                                                            }
                                                        }
                                                    },
                                                );
                                            } else {
                                                let n = cs.observer_count;
                                                ui.label(
                                                    egui::RichText::new(if zh {
                                                        format!(
                                                            "当前为主控端 · {n} 位观看者在线"
                                                        )
                                                    } else {
                                                        format!(
                                                            "Active Controller · {n} viewer(s) watching"
                                                        )
                                                    })
                                                    .size(11.5)
                                                    .strong()
                                                    .color(c32(pal.text_primary, 255)),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if ui
                                                            .small_button(if zh {
                                                                "释放控制权"
                                                            } else {
                                                                "Release Control"
                                                            })
                                                            .clicked()
                                                        {
                                                            actions.push(UiAction::ReleaseControl);
                                                        }
                                                    },
                                                );
                                            }
                                        });
                                    });
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);

                            match *stream_ctx.drawer_tab {
                                HudDrawerTab::QuickControls => {
                                    draw_quick_controls_tab(
                                        ui,
                                        &mut stream_ctx,
                                        screen_rect,
                                        &mut actions,
                                    );
                                }
                                HudDrawerTab::AdvancedTelemetry => {
                                    draw_advanced_telemetry_tab(
                                        ui,
                                        telemetry,
                                        &readout,
                                        &mut stream_ctx,
                                        &mut actions,
                                    );
                                }
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // Footer Quick Actions
                            let can_control_now = !stream_ctx.view_only
                                && !stream_ctx.host_session_permissions.view_only
                                && stream_ctx.host_session_permissions.allow_keyboard_mouse
                                && stream_ctx.control_state.your_role
                                    == ClientControlRole::Controller;
                            ui.horizontal(|ui| {
                                let smart_tag = if stream_ctx.mouse_mode == MouseMode::SmartHybrid {
                                    if zh { " · 智能" } else { " · Smart" }
                                } else {
                                    ""
                                };
                                let mouse_btn_lbl = if stream_ctx.mouse_captured {
                                    if zh {
                                        format!("切换办公鼠标{smart_tag}")
                                    } else {
                                        format!("Office Mouse{smart_tag}")
                                    }
                                } else if zh {
                                    format!("锁定游戏鼠标{smart_tag}")
                                } else {
                                    format!("Game Mouse{smart_tag}")
                                };
                                if ui
                                    .add_enabled(can_control_now, egui::Button::new(mouse_btn_lbl))
                                    .clicked()
                                {
                                    actions.push(UiAction::SetOsdMode(collapse_target));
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
                                if stream_ctx.can_show_launcher
                                    && ui
                                        .button(if zh {
                                            "切回控制台"
                                        } else {
                                            "Console"
                                        })
                                        .clicked()
                                {
                                    actions.push(UiAction::ShowLauncher);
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

                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(stream_ctx.hotkey_hint)
                                    .size(10.5)
                                    .color(c32(pal.text_muted, 255)),
                            );
                        });
                });
        }
    }

    actions
}
