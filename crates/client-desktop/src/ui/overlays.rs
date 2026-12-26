use std::time::Instant;

use egui::{Color32, CornerRadius, Stroke, Vec2};
use prismlink_protocol::LinkProfileKind;

use crate::theme::{HudLocale, HudPalette, HudTheme};

use super::link_profile_label;
use super::painters::{
    c32, paint_prism_mark, paint_status_dot, paint_status_glyph, vector_close_button,
};
use super::state::{
    PendingHandoffUi, ReconnectPhase, ReconnectUiState, UiAction, VoiceTypingState,
};

/// Floating driverless Voice Typing & UTF-8 text injection panel (`Ctrl+Alt+Shift+V`).
pub fn draw_voice_typing_window(
    ctx: &egui::Context,
    state: &mut VoiceTypingState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
    whiteboard_active: bool,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();
    let y_off = if whiteboard_active { -76.0 } else { -32.0 };
    let win_w = (ctx.content_rect().width() - 24.0).clamp(280.0, 450.0);

    egui::Area::new(egui::Id::new("prism_voice_typing_float"))
        .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, y_off))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 246))
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, c32(pal.accent, 190)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(115),
                })
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(win_w);
                    ui.horizontal(|ui| {
                        paint_prism_mark(
                            ui,
                            14.0,
                            c32(pal.accent, 255),
                            c32(pal.status_p2p, 235),
                        );
                        ui.label(
                            egui::RichText::new(if zh {
                                "语音听写与 UTF-8 焦点注入"
                            } else {
                                "Voice Typing & UTF-8 Focus Inject"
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
                            .desired_width((win_w - 14.0).max(200.0))
                            .hint_text(if zh {
                                "输入中文或英文文本，按 Enter 立即注入被控端…"
                            } else {
                                "Type UTF-8 text and press Enter to inject…"
                            }),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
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
                                "停止并本地识别"
                            } else {
                                "Stop & Transcribe"
                            }
                        } else if zh {
                            "开始本地语音听写"
                        } else {
                            "Record Local ASR"
                        };
                        if state.recording {
                            paint_status_dot(ui, c32(pal.status_danger, 255), false);
                        }
                        if ui
                            .add_enabled(state.asr_available, egui::Button::new(rec_label))
                            .on_disabled_hover_text(if zh {
                                "配置环境变量 PRISMLINK_ASR_CMD（例如 'whisper-cli -m model.bin -f {wav} --no-timestamps'）以启用本地麦克风语音识别。"
                            } else {
                                "Set PRISMLINK_ASR_CMD (e.g. 'whisper-cli -m model.bin -f {wav} --no-timestamps') to enable local mic ASR."
                            })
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

/// Non-blocking top-center auto-reconnect countdown banner with manual Cancel button.
pub fn draw_reconnect_banner(
    ctx: &egui::Context,
    state: &ReconnectUiState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();

    egui::Area::new(egui::Id::new("prism_auto_reconnect_banner"))
        .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 20.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 248))
                .corner_radius(CornerRadius::same(12))
                .stroke(Stroke::new(1.2_f32, c32(pal.status_derp, 230)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                })
                .inner_margin(egui::Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let host = &state.host_name;
                        let attempt = state.attempt;
                        let max = state.max_attempts;
                        let msg = match (state.phase, zh) {
                            (ReconnectPhase::Countdown(seconds), true) => {
                                format!("{seconds} 秒后重连 {host}（第 {attempt}/{max} 次）")
                            }
                            (ReconnectPhase::Countdown(seconds), false) => {
                                format!("Retrying {host} in {seconds}s ({attempt}/{max})")
                            }
                            (ReconnectPhase::Connecting, true) => {
                                format!("正在重连 {host}（第 {attempt}/{max} 次）…")
                            }
                            (ReconnectPhase::Connecting, false) => {
                                format!("Reconnecting to {host} ({attempt}/{max})…")
                            }
                            (ReconnectPhase::AwaitingApproval, true) => {
                                format!("等待 {host} 批准重连…")
                            }
                            (ReconnectPhase::AwaitingApproval, false) => {
                                format!("Waiting for {host} to approve reconnection…")
                            }
                        };
                        ui.label(
                            egui::RichText::new(msg)
                                .size(12.5)
                                .strong()
                                .color(c32(pal.status_derp, 255)),
                        );
                        ui.add_space(10.0);
                        if ui.button(if zh { "取消重连" } else { "Cancel" }).clicked() {
                            actions.push(UiAction::CancelReconnect);
                        }
                    });
                    if let Some(err) = &state.last_error {
                        ui.label(
                            egui::RichText::new(err)
                                .monospace()
                                .size(10.5)
                                .color(c32(pal.text_muted, 255)),
                        );
                    }
                });
        });

    actions
}

/// Non-intrusive floating corner toast pill inside the streaming viewport
/// (configurable `top_right` / `bottom_right`, auto-offsets around HUD/handoff cards,
/// and reports hover state so auto-dismiss pauses while the user reads or interacts).
#[allow(clippy::too_many_arguments)]
pub fn draw_notification_toast(
    ctx: &egui::Context,
    title: &str,
    body: &str,
    open_chat_on_click: bool,
    toast_position: &str,
    hud_position: &str,
    has_handoff_banner: bool,
    theme: HudTheme,
    locale: HudLocale,
) -> (Vec<UiAction>, bool, bool) {
    let pal = HudPalette::for_theme(theme);
    let mut actions = Vec::new();
    let mut dismissed = false;
    let (anchor, offset) = if toast_position == "bottom_right" {
        let y = if hud_position == "bottom_right" {
            -70.0
        } else {
            -20.0
        };
        (egui::Align2::RIGHT_BOTTOM, egui::vec2(-18.0, y))
    } else {
        let y = if has_handoff_banner {
            156.0
        } else if hud_position == "top_right" {
            62.0
        } else {
            20.0
        };
        (egui::Align2::RIGHT_TOP, egui::vec2(-18.0, y))
    };
    let area_resp = egui::Area::new(egui::Id::new("prismlink_stream_toast"))
        .anchor(anchor, offset)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, pal.glass_alpha))
                .stroke(egui::Stroke::new(1.0_f32, c32(pal.accent, 230)))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_max_width((ctx.content_rect().width() - 66.0).clamp(120.0, 340.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(title)
                                .strong()
                                .size(12.5)
                                .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if locale.is_zh() {
                                "关闭通知"
                            } else {
                                "Dismiss notification"
                            };
                            let close = vector_close_button(
                                ui,
                                c32(pal.text_secondary, 255),
                                c32(pal.text_primary, 255),
                            )
                            .on_hover_text(label);
                            close.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                            });
                            if close.clicked() {
                                dismissed = true;
                            }
                            if open_chat_on_click {
                                let label = match locale {
                                    HudLocale::ZhCn => "打开聊天",
                                    HudLocale::En => "Open Chat",
                                };
                                if ui
                                    .small_button(
                                        egui::RichText::new(label)
                                            .size(11.0)
                                            .color(c32(pal.accent, 255)),
                                    )
                                    .clicked()
                                {
                                    actions.push(UiAction::SetChatDrawerOpen(true));
                                    dismissed = true;
                                }
                            }
                        });
                    });
                    if !body.is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(body)
                                .size(12.0)
                                .color(c32(pal.text_secondary, 255)),
                        );
                    }
                });
        });
    let hovered = area_resp.response.hovered()
        || ctx
            .pointer_hover_pos()
            .is_some_and(|p| area_resp.response.rect.contains(p));
    (actions, dismissed, hovered)
}

/// Non-blocking top-right Control Handoff Approval card rendered for the active controller even
/// when `OsdDisplayMode::Hidden` is active. Supports both pointer click and `Ctrl+Alt+Y / N`.
pub fn draw_handoff_approval_card(
    ctx: &egui::Context,
    pending: &PendingHandoffUi,
    now: Instant,
    theme: HudTheme,
    locale: HudLocale,
    kde_safe_hotkeys: bool,
) -> Vec<UiAction> {
    let pal = HudPalette::for_theme(theme);
    let zh = locale.is_zh();
    let mut actions = Vec::new();
    let total_secs = pending
        .expires_at
        .saturating_duration_since(pending.created_at)
        .as_secs_f32()
        .max(1.0);
    let rem_secs = pending
        .expires_at
        .saturating_duration_since(now)
        .as_secs_f32();
    let progress = (rem_secs / total_secs).clamp(0.0, 1.0);
    let rem_display = rem_secs.ceil() as u32;
    let requester = if pending.requester_name.trim().is_empty() {
        if zh {
            "其他客户端"
        } else {
            "Another client"
        }
    } else {
        pending.requester_name.as_str()
    };

    egui::Area::new(egui::Id::new("prismlink_handoff_approval_card"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-18.0, 18.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, 246))
                .stroke(egui::Stroke::new(1.5_f32, c32(pal.accent, 245)))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(14, 11))
                .show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.horizontal(|ui| {
                        paint_status_dot(ui, c32(pal.accent, 255), false);
                        ui.label(
                            egui::RichText::new(if zh {
                                "控制权接管请求"
                            } else {
                                "Control Handoff Request"
                            })
                            .strong()
                            .size(13.0)
                            .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{rem_display}s"))
                                    .monospace()
                                    .size(11.5)
                                    .strong()
                                    .color(c32(pal.status_derp, 255)),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if zh {
                            format!("「{requester}」请求接管此主机的远程控制权")
                        } else {
                            format!("{requester} is requesting control of this host")
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    if !pending.reason.trim().is_empty() {
                        ui.label(
                            egui::RichText::new(&pending.reason)
                                .size(11.0)
                                .color(c32(pal.text_muted, 255)),
                        );
                    }
                    ui.add_space(6.0);
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .desired_height(4.0)
                            .fill(c32(pal.accent, 240)),
                    );
                    ui.add_space(7.0);
                    ui.horizontal(|ui| {
                        let (approve_key, deny_key) = if cfg!(target_os = "macos") {
                            ("⌃⌥Y", "⌃⌥N")
                        } else if kde_safe_hotkeys {
                            ("Ctrl+Shift+Y", "Ctrl+Shift+N")
                        } else {
                            ("Ctrl+Alt+Y", "Ctrl+Alt+N")
                        };
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    format!("同意移交 ({approve_key})")
                                } else {
                                    format!("Approve ({approve_key})")
                                })
                                .strong()
                                .size(11.5)
                                .color(c32(pal.status_lan, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RespondControlHandoff {
                                request_id: pending.request_id,
                                approve: true,
                            });
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    format!("拒绝 ({deny_key})")
                                } else {
                                    format!("Deny ({deny_key})")
                                })
                                .size(11.5)
                                .color(c32(pal.status_danger, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RespondControlHandoff {
                                request_id: pending.request_id,
                                approve: false,
                            });
                        }
                    });
                });
        });

    actions
}

/// Centered diagnostic overlay rendered when a streaming session has been connected for >= 4s
/// without receiving a decoded first video frame, preventing silent black screens.
#[allow(clippy::too_many_arguments)]
pub fn draw_no_video_diagnostic_overlay(
    ctx: &egui::Context,
    host_name: &str,
    host_udp_port: u16,
    link_kind: LinkProfileKind,
    udp_rx_packets: u64,
    elapsed_secs: u64,
    relay_configured: bool,
    auto_relay_attempted: bool,
    theme: HudTheme,
    locale: HudLocale,
) -> Vec<UiAction> {
    let pal = HudPalette::for_theme(theme);
    let zh = locale.is_zh();
    let mut actions = Vec::new();
    let udp_blocked = udp_rx_packets == 0;

    egui::Area::new(egui::Id::new("prismlink_no_video_diag"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, 246))
                .stroke(egui::Stroke::new(
                    1.2_f32,
                    if udp_blocked {
                        c32(pal.status_derp, 235)
                    } else {
                        c32(pal.accent, 225)
                    },
                ))
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_max_width(440.0);
                    ui.horizontal(|ui| {
                        paint_status_glyph(
                            ui,
                            false,
                            c32(pal.status_lan, 255),
                            if udp_blocked {
                                c32(pal.status_derp, 255)
                            } else {
                                c32(pal.accent, 255)
                            },
                        );
                        ui.label(
                            egui::RichText::new(if udp_blocked {
                                if zh {
                                    "未收到远程视频流（UDP 可能被拦截）"
                                } else {
                                    "No Video Stream Received (UDP Blocked)"
                                }
                            } else if zh {
                                "正在等待被控端关键帧画面"
                            } else {
                                "Waiting for First Video Keyframe"
                            })
                            .strong()
                            .size(14.5)
                            .color(c32(pal.text_primary, 255)),
                        );
                    });
                    ui.add_space(6.0);
                    let link_label = link_profile_label(link_kind, zh);
                    ui.label(
                        egui::RichText::new(if zh {
                            format!(
                                "主机：{host_name} · 链路：{link_label} · 已等待 {elapsed_secs}s · UDP 收包：{udp_rx_packets}"
                            )
                        } else {
                            format!(
                                "Host: {host_name} · Link: {link_label} · Elapsed: {elapsed_secs}s · UDP RX: {udp_rx_packets}"
                            )
                        })
                        .monospace()
                        .size(11.5)
                        .color(c32(pal.text_muted, 255)),
                    );
                    ui.add_space(8.0);
                    let explanation = if udp_blocked {
                        if zh {
                            let port_hint = if host_udp_port > 0 {
                                format!("UDP {host_udp_port}")
                            } else {
                                "UDP 媒体端口".to_owned()
                            };
                            if auto_relay_attempted {
                                format!(
                                    "控制通道已连上，但未收到任何视频 UDP 数据包（已尝试自动切换中继）。请检查防火墙是否放行 {port_hint}，或确认 Clash/Mihomo/Surge TUN 代理未劫持局域网/中继 UDP。"
                                )
                            } else if !relay_configured {
                                format!(
                                    "控制通道已连上，但未收到任何视频 UDP 数据包。常见原因：被控端防火墙未放行 {port_hint}、跨网 NAT 拦截，或本机代理 TUN（Clash/Mihomo/Surge）拦截了 UDP。可在设置中配置中继服务器（Relay）自动穿透。"
                                )
                            } else {
                                format!(
                                    "控制通道已连上，但未收到视频 UDP 数据包。请检查 {port_hint} 或中继节点连通性。"
                                )
                            }
                        } else {
                            let port_hint = if host_udp_port > 0 {
                                format!("UDP {host_udp_port}")
                            } else {
                                "the UDP media port".to_owned()
                            };
                            format!(
                                "Control TCP connected, but 0 video UDP packets arrived. Verify firewall allows {port_hint}, check local VPN/TUN proxy rules (Clash/Mihomo/Surge), or configure a PrismLink Relay server."
                            )
                        }
                    } else if zh {
                        "已收到 UDP 数据包，但尚未完成首帧解码。可能是被控端处于锁屏/受保护界面、无屏幕刷新或硬件编码器正在重启，可尝试点击“强制刷新关键帧”。"
                            .to_owned()
                    } else {
                        "UDP packets are arriving, but the first keyframe has not decoded yet. The host may be on a protected/static screen or reinitializing its encoder. Try Force Keyframe."
                            .to_owned()
                    };
                    ui.label(
                        egui::RichText::new(explanation)
                            .size(12.2)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    "强制刷新关键帧 (IDR)"
                                } else {
                                    "Force Keyframe (IDR)"
                                })
                                .strong()
                                .size(12.0)
                                .color(c32(pal.accent, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RequestIdr);
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh { "重新连接" } else { "Reconnect" })
                                    .size(12.0)
                                    .color(c32(pal.text_primary, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ReconnectNow);
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh { "断开连接" } else { "Disconnect" })
                                    .size(12.0)
                                    .color(c32(pal.status_danger, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::Disconnect);
                        }
                    });
                });
        });

    actions
}
